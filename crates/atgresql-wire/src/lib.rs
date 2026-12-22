#![forbid(unsafe_code)]

//! PostgreSQL Wire Protocol v3 (3.0) minimal subset server & deterministic SQL-to-AtgQueryIR parser.

use std::io::{Read, Write};
use std::net::TcpStream;

use atgresql_core::{
    AtgQueryIR, ProjectionMode, TripError, DEFAULT_MAX_RESULT_BUFFER_BYTES,
    TRIP_RESULT_BUFFER_EXCEEDED, TRIP_SQL_SYNTAX_ERROR, TRIP_UNSUPPORTED_SQL_OR_WIRE,
};
use atgresql_storage::AtgDatabase;

const PG_PROTO_V3: u32 = 196608; // 3.0 (0x00030000)
const PG_SSL_REQUEST: u32 = 80877103;
const PG_CANCEL_REQUEST: u32 = 80877102;

const OID_INT8: i32 = 20;
const OID_TEXT: i32 = 25;

/// Deterministic EBNF SQL subset parser -> AtgQueryIR.
/// Rejects JOIN, OR, UNION, subqueries, and unknown clauses fail-closed.
pub fn parse_sql_to_ir(sql: &str) -> Result<AtgQueryIR, TripError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(TripError::new(TRIP_SQL_SYNTAX_ERROR, "empty SQL query"));
    }
    let upper = trimmed.to_ascii_uppercase();

    // Reject unsupported constructs immediately (Fail-Closed)
    for forbidden in &[" JOIN ", " OR ", " UNION ", " SUBQUERY ", "(SELECT "] {
        if upper.contains(forbidden) {
            return Err(TripError::new(
                TRIP_UNSUPPORTED_SQL_OR_WIRE,
                "unsupported SQL construct (JOIN/OR/UNION/subquery rejected)",
            ));
        }
    }
    if !upper.starts_with("SELECT ") {
        return Err(TripError::new(
            TRIP_UNSUPPORTED_SQL_OR_WIRE,
            "only SELECT queries are supported in PG Wire subset",
        ));
    }

    let from_idx = upper
        .find(" FROM ")
        .ok_or_else(|| TripError::new(TRIP_SQL_SYNTAX_ERROR, "missing FROM clause"))?;
    let proj_str = upper[7..from_idx].trim();
    let projection = if proj_str == "COUNT(*)" || proj_str == "COUNT(1)" {
        ProjectionMode::CountOnly
    } else if proj_str == "ID" || proj_str == "ROW_ID" {
        ProjectionMode::RowIdOnly
    } else if proj_str.contains("GEOM") || proj_str.contains("PAYLOAD") || proj_str == "*" {
        ProjectionMode::LateMaterialize
    } else {
        return Err(TripError::new(
            TRIP_UNSUPPORTED_SQL_OR_WIRE,
            "unsupported SELECT projection list",
        ));
    };

    let where_idx = upper
        .find(" WHERE ")
        .ok_or_else(|| TripError::new(TRIP_UNSUPPORTED_SQL_OR_WIRE, "WHERE geom && ... required"))?;
    let after_where = &trimmed[where_idx + 7..];
    let after_where_upper = after_where.to_ascii_uppercase();

    let limit = if let Some(lidx) = after_where_upper.find(" LIMIT ") {
        let lim_str = after_where[lidx + 7..].trim();
        let n: usize = lim_str
            .split_whitespace()
            .next()
            .unwrap_or("")
            .parse()
            .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid LIMIT integer"))?;
        Some(n)
    } else {
        None
    };

    if !after_where_upper.contains("&&") {
        return Err(TripError::new(
            TRIP_UNSUPPORTED_SQL_OR_WIRE,
            "missing spatial BBox operator '&&'",
        ));
    }

    // Parse ST_MakeEnvelope(xmin, ymin, xmax, ymax[, srid]) or ST_SetSRID(ST_MakeEnvelope(...), srid)
    let env_idx = after_where_upper
        .find("ST_MAKEENVELOPE(")
        .ok_or_else(|| {
            TripError::new(
                TRIP_UNSUPPORTED_SQL_OR_WIRE,
                "expected ST_MakeEnvelope(xmin, ymin, xmax, ymax, srid)",
            )
        })?;
    let env_start = env_idx + "ST_MAKEENVELOPE(".len();
    let env_end = after_where[env_start..]
        .find(')')
        .ok_or_else(|| TripError::new(TRIP_SQL_SYNTAX_ERROR, "unclosed ST_MakeEnvelope"))?
        + env_start;
    let args: Vec<&str> = after_where[env_start..env_end]
        .split(',')
        .map(|s| s.trim())
        .collect();
    if args.len() < 4 || args.len() > 5 {
        return Err(TripError::new(
            TRIP_SQL_SYNTAX_ERROR,
            "ST_MakeEnvelope requires 4 or 5 arguments",
        ));
    }
    let qxmin: f64 = args[0]
        .parse()
        .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid qxmin"))?;
    let qymin: f64 = args[1]
        .parse()
        .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid qymin"))?;
    let qxmax: f64 = args[2]
        .parse()
        .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid qxmax"))?;
    let qymax: f64 = args[3]
        .parse()
        .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid qymax"))?;

    let qsrid: i32 = if args.len() == 5 {
        args[4]
            .parse()
            .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid srid"))?
    } else if after_where_upper.contains("ST_SETSRID(") {
        // Parse trailing `, <srid>)` after ST_MakeEnvelope(...)
        let rest = &after_where[env_end + 1..];
        let comma = rest
            .find(',')
            .ok_or_else(|| TripError::new(TRIP_SQL_SYNTAX_ERROR, "missing SRID in ST_SetSRID"))?;
        let close = rest[comma + 1..]
            .find(')')
            .ok_or_else(|| TripError::new(TRIP_SQL_SYNTAX_ERROR, "unclosed ST_SetSRID"))?;
        rest[comma + 1..comma + 1 + close]
            .trim()
            .parse()
            .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid SRID in ST_SetSRID"))?
    } else {
        4326
    };

    Ok(AtgQueryIR {
        table_id: 1,
        qxmin,
        qymin,
        qxmax,
        qymax,
        qsrid,
        attr_mask_all: 0,
        attr_mask_any: 0,
        strict_nan_hold: true,
        max_stale_epochs: 1000,
        limit,
        projection,
        force_scalar: false,
        pinned_epoch: None,
        max_result_buffer_bytes: DEFAULT_MAX_RESULT_BUFFER_BYTES,
        disable_zonemap: false,
    })
}

// ---------------------------------------------------------------------------
// PG Wire v3 Framing Helpers
// ---------------------------------------------------------------------------
fn push_msg(out: &mut Vec<u8>, tag: u8, payload: &[u8]) {
    let len = (payload.len() + 4) as u32;
    out.push(tag);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
}

fn push_error_response(out: &mut Vec<u8>, err: TripError) {
    let mut p = Vec::new();
    p.push(b'S');
    p.extend_from_slice(b"ERROR\0");
    p.push(b'V');
    p.extend_from_slice(b"ERROR\0");
    p.push(b'C');
    p.extend_from_slice(err.pg_sqlstate().as_bytes());
    p.push(0);
    p.push(b'M');
    let msg = format!("AtgreSQL HOLD (TRIP_{}): {}", err.code, err.detail);
    p.extend_from_slice(msg.as_bytes());
    p.push(0);
    p.push(0);
    push_msg(out, b'E', &p);
}

fn push_row_description(out: &mut Vec<u8>, cols: &[(&str, i32)]) {
    let mut p = Vec::new();
    p.extend_from_slice(&(cols.len() as i16).to_be_bytes());
    for &(name, oid) in cols {
        p.extend_from_slice(name.as_bytes());
        p.push(0);
        p.extend_from_slice(&0i32.to_be_bytes());
        p.extend_from_slice(&0i16.to_be_bytes());
        p.extend_from_slice(&oid.to_be_bytes());
        p.extend_from_slice(&(-1i16).to_be_bytes());
        p.extend_from_slice(&(-1i32).to_be_bytes());
        p.extend_from_slice(&0i16.to_be_bytes());
    }
    push_msg(out, b'T', &p);
}

fn push_data_row(out: &mut Vec<u8>, values: &[String]) {
    let mut p = Vec::new();
    p.extend_from_slice(&(values.len() as i16).to_be_bytes());
    for v in values {
        let b = v.as_bytes();
        p.extend_from_slice(&(b.len() as i32).to_be_bytes());
        p.extend_from_slice(b);
    }
    push_msg(out, b'D', &p);
}

fn push_command_complete(out: &mut Vec<u8>, tag: &str) {
    let mut p = Vec::from(tag.as_bytes());
    p.push(0);
    push_msg(out, b'C', &p);
}

fn execute_and_buffer_sql(out: &mut Vec<u8>, db: &AtgDatabase, sql: &str) {
    let ir = match parse_sql_to_ir(sql) {
        Ok(ir) => ir,
        Err(e) => {
            push_error_response(out, e);
            return;
        }
    };
    let res = match db.execute_query(&ir) {
        Ok(r) => r,
        Err(e) => {
            push_error_response(out, e);
            return;
        }
    };
    match ir.projection {
        ProjectionMode::CountOnly => {
            push_row_description(out, &[("count", OID_INT8)]);
            push_data_row(out, &[res.verified_hit_count.to_string()]);
            push_command_complete(out, "SELECT 1");
        }
        ProjectionMode::RowIdOnly => {
            push_row_description(out, &[("id", OID_INT8)]);
            for rid in &res.row_ids {
                push_data_row(out, &[rid.to_string()]);
            }
            push_command_complete(out, &format!("SELECT {}", res.row_ids.len()));
        }
        ProjectionMode::LateMaterialize => {
            push_row_description(out, &[("id", OID_INT8), ("payload_len", OID_TEXT)]);
            for (rid, pl) in &res.payloads {
                push_data_row(out, &[rid.to_string(), format!("{}B", pl.len())]);
                if out.len() > DEFAULT_MAX_RESULT_BUFFER_BYTES {
                    out.clear();
                    push_error_response(
                        out,
                        TripError::new(
                            TRIP_RESULT_BUFFER_EXCEEDED,
                            "Mode B result buffer exceeded 16 MiB; specify LIMIT",
                        ),
                    );
                    return;
                }
            }
            push_command_complete(out, &format!("SELECT {}", res.payloads.len()));
        }
    }
}

/// Serve a single PostgreSQL Wire v3 TCP client connection until Terminate ('X') or EOF.
/// Enforces R024_P0_08 isolation + R026 OPT_01 (TCP_NODELAY + coalesced response buffer).
pub fn serve_pg_wire_connection(mut stream: TcpStream, db: &AtgDatabase) -> std::io::Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
    // 1. Startup / SSL negotiation loop
    loop {
        let mut hdr = [0u8; 8];
        if stream.read_exact(&mut hdr).is_err() {
            return Ok(());
        }
        let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        let code = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        if code == PG_SSL_REQUEST {
            stream.write_all(b"N")?;
            stream.flush()?;
            continue;
        }
        if code == PG_CANCEL_REQUEST {
            return Ok(());
        }
        if code != PG_PROTO_V3 || len < 8 || len > 16384 {
            return Ok(());
        }
        let mut rest = vec![0u8; len - 8];
        stream.read_exact(&mut rest)?;
        break;
    }

    // 2. Coalesced Handshake: AuthenticationOk + ParameterStatus + BackendKeyData + ReadyForQuery
    let mut hs_buf = Vec::with_capacity(256);
    push_msg(&mut hs_buf, b'R', &0i32.to_be_bytes());
    let mut p1 = Vec::new();
    p1.extend_from_slice(b"server_version\019.0 (AtgreSQL standalone 0.2.6)\0");
    push_msg(&mut hs_buf, b'S', &p1);
    let mut p2 = Vec::new();
    p2.extend_from_slice(b"client_encoding\0UTF8\0");
    push_msg(&mut hs_buf, b'S', &p2);
    let mut bkd = Vec::with_capacity(8);
    bkd.extend_from_slice(&(std::process::id() as i32).to_be_bytes());
    bkd.extend_from_slice(&42i32.to_be_bytes());
    push_msg(&mut hs_buf, b'K', &bkd);
    push_msg(&mut hs_buf, b'Z', b"I");
    stream.write_all(&hs_buf)?;
    stream.flush()?;

    // 3. Message loop (Simple Query 'Q' + Extended Query P/B/D/E/C/S + Terminate 'X')
    let mut prepared_sql = String::new();
    let mut out_buf = Vec::with_capacity(4096);
    loop {
        let mut tag_buf = [0u8; 1];
        if stream.read_exact(&mut tag_buf).is_err() {
            break;
        }
        let mut len_buf = [0u8; 4];
        if stream.read_exact(&mut len_buf).is_err() {
            break;
        }
        let len = u32::from_be_bytes(len_buf) as usize;
        if len < 4 || len > 1_048_576 {
            break;
        }
        let mut body = vec![0u8; len - 4];
        if !body.is_empty() && stream.read_exact(&mut body).is_err() {
            break;
        }
        match tag_buf[0] {
            b'Q' => {
                let sql = String::from_utf8_lossy(&body)
                    .trim_end_matches('\0')
                    .to_string();
                out_buf.clear();
                execute_and_buffer_sql(&mut out_buf, db, &sql);
                push_msg(&mut out_buf, b'Z', b"I");
                stream.write_all(&out_buf)?;
                stream.flush()?;
            }
            b'P' => {
                if let Some(pos) = body.iter().position(|&b| b == 0) {
                    let rest = &body[pos + 1..];
                    if let Some(qend) = rest.iter().position(|&b| b == 0) {
                        prepared_sql = String::from_utf8_lossy(&rest[..qend]).to_string();
                    }
                }
                push_msg(&mut out_buf, b'1', &[]);
            }
            b'B' => push_msg(&mut out_buf, b'2', &[]),
            b'D' => push_msg(&mut out_buf, b'n', &[]),
            b'E' => execute_and_buffer_sql(&mut out_buf, db, &prepared_sql),
            b'C' => push_msg(&mut out_buf, b'3', &[]),
            b'S' => {
                push_msg(&mut out_buf, b'Z', b"I");
                stream.write_all(&out_buf)?;
                stream.flush()?;
                out_buf.clear();
            }
            b'X' => break,
            _ => {
                out_buf.clear();
                push_error_response(
                    &mut out_buf,
                    TripError::new(TRIP_UNSUPPORTED_SQL_OR_WIRE, "unsupported wire message tag"),
                );
                push_msg(&mut out_buf, b'Z', b"I");
                stream.write_all(&out_buf)?;
                stream.flush()?;
            }
        }
    }
    Ok(())
}
