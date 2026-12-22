#![forbid(unsafe_code)]

//! AtgreSQL Standalone CLI Binary (`atgresql`)
//! - Mode A: Strict NDJSON IPC (stdin/stdout) with yr-gates exit codes {0, 10, 11, 12, 13}
//! - Mode B: PostgreSQL Wire Protocol v3 TCP server (`--listen 127.0.0.1:5433`)
//! - `init-bench`: Populate deterministic N-row spatial dataset (with R021 trailing-page fix)
//! - `selftest`: Run G_BUILD_02 (MVCC + Crash Recovery + Fail-Closed) & G_BUILD_03 (U04 + WKB/WKT + Parity)

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process;
use std::sync::Arc;

use atgresql_core::{
    encode_atg8_v2_page, encode_ewkb, fnv1a_4pages_interleaved, fnv1a_page_scalar, format_ewkt,
    parse_ewkb, parse_ewkt, write_i32_le, AtgQueryIR, Geom, ParsedGeometry, ProjectionMode,
    RowInput, TripError, FLAG_IS_EMPTY, FLAG_IS_TOMBSTONE, OFF_SRID, PAGE_BYTES,
    TRIP_CHECKSUM_MISMATCH, TRIP_EPOCH_EXPIRED, TRIP_INVERTED_BBOX, TRIP_NON_FINITE_COORD,
    TRIP_RUNTIME_PANIC_OR_SIGNAL, TRIP_SRID_MISMATCH, TRIP_SQL_SYNTAX_ERROR,
    TRIP_TRUNCATED_OR_MISALIGNED_PAGE,
};
use atgresql_storage::{AtgDatabase, StoredRecord};
use atgresql_wire::serve_pg_wire_connection;

fn install_fail_closed_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = info.to_string().replace('"', "'");
        eprintln!(
            "{{\"verdict\":\"HOLD\",\"trip_cause\":{},\"exit_code\":13,\"detail\":\"{}\"}}",
            TRIP_RUNTIME_PANIC_OR_SIGNAL, msg
        );
        process::exit(13);
    }));
}

fn get_arg(args: &[String], flag: &str) -> Option<String> {
    for i in 0..args.len() {
        if args[i] == flag && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
    }
    None
}

fn generate_deterministic_records(n: usize) -> Vec<StoredRecord> {
    let mut out = Vec::with_capacity(n);
    for idx in 0..n {
        // R021 T6 fix: ALWAYS use global idx across all pages including trailing partial page!
        let x0 = ((idx % 64) as f64) * (100.0 / 64.0);
        let y0 = (((idx / 64) % 56) as f64) * (100.0 / 56.0);
        let x1 = x0 + 0.01;
        let y1 = y0 + 0.01;
        let pg = ParsedGeometry {
            srid: Some(4326),
            has_z: false,
            has_m: false,
            geom: Geom::Point(Some((x0, y0))),
        };
        let payload = encode_ewkb(&pg).unwrap_or_default();
        out.push(StoredRecord {
            row_id: (idx as u64) + 1,
            xmin: x0,
            ymin: y0,
            xmax: x1,
            ymax: y1,
            srid: 4326,
            attr_mask: 0x03,
            row_flags: 0,
            payload,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency JSON field extractor for Mode A Strict NDJSON IPC
// ---------------------------------------------------------------------------
fn extract_json_val<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{}\"", key);
    let idx = line.find(&pat)?;
    let rest = &line[idx + pat.len()..];
    let colon = rest.find(':')?;
    let val_start = rest[colon + 1..].trim_start();
    if let Some(stripped) = val_start.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(&stripped[..end])
    } else {
        let end = val_start
            .find(|c: char| c == ',' || c == '}' || c.is_whitespace())
            .unwrap_or(val_start.len());
        Some(&val_start[..end])
    }
}

fn parse_ndjson_query(line: &str) -> Result<AtgQueryIR, TripError> {
    if !line.trim().starts_with('{') || !line.trim().ends_with('}') {
        return Err(TripError::new(
            TRIP_SQL_SYNTAX_ERROR,
            "invalid NDJSON object framing",
        ));
    }
    let parse_f64 = |k: &str| -> Result<f64, TripError> {
        extract_json_val(line, k)
            .ok_or_else(|| TripError::new(TRIP_SQL_SYNTAX_ERROR, "missing numeric BBox field"))?
            .parse::<f64>()
            .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid float field"))
    };
    let qxmin = parse_f64("qxmin")?;
    let qymin = parse_f64("qymin")?;
    let qxmax = parse_f64("qxmax")?;
    let qymax = parse_f64("qymax")?;
    let qsrid: i32 = extract_json_val(line, "qsrid")
        .unwrap_or("4326")
        .parse()
        .map_err(|_| TripError::new(TRIP_SQL_SYNTAX_ERROR, "invalid qsrid"))?;
    let projection = match extract_json_val(line, "projection").unwrap_or("CountOnly") {
        "CountOnly" => ProjectionMode::CountOnly,
        "RowIdOnly" => ProjectionMode::RowIdOnly,
        "LateMaterialize" => ProjectionMode::LateMaterialize,
        _ => {
            return Err(TripError::new(
                TRIP_SQL_SYNTAX_ERROR,
                "unknown projection mode",
            ))
        }
    };
    let limit = extract_json_val(line, "limit").and_then(|v| v.parse::<usize>().ok());
    let force_scalar = extract_json_val(line, "force_scalar") == Some("true");
    let strict_nan_hold = extract_json_val(line, "strict_nan_hold") != Some("false");
    let max_stale_epochs = extract_json_val(line, "max_stale_epochs")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1000);
    let pinned_epoch = extract_json_val(line, "pinned_epoch").and_then(|v| v.parse::<u64>().ok());
    let max_result_buffer_bytes = extract_json_val(line, "max_result_buffer_bytes")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(atgresql_core::DEFAULT_MAX_RESULT_BUFFER_BYTES);
    let disable_zonemap = extract_json_val(line, "disable_zonemap") == Some("true");

    Ok(AtgQueryIR {
        table_id: 1,
        qxmin,
        qymin,
        qxmax,
        qymax,
        qsrid,
        attr_mask_all: 0,
        attr_mask_any: 0,
        strict_nan_hold,
        max_stale_epochs,
        limit,
        projection,
        force_scalar,
        pinned_epoch,
        max_result_buffer_bytes,
        disable_zonemap,
    })
}

fn run_mode_a_ipc(data_dir: PathBuf) -> i32 {
    let db = match AtgDatabase::open_or_create(&data_dir) {
        Ok(d) => d,
        Err(e) => {
            println!(
                "{{\"verdict\":\"HOLD\",\"trip_cause\":{},\"exit_code\":{},\"detail\":\"{}\"}}",
                e.code,
                e.yr_gates_exit_code(),
                e.detail
            );
            return e.yr_gates_exit_code();
        }
    };

    let stdin = io::stdin();
    let mut worst_exit = 0i32;
    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => return 13,
        };
        if line.trim().is_empty() {
            continue;
        }
        let ir = match parse_ndjson_query(&line) {
            Ok(ir) => ir,
            Err(e) => {
                let code = e.yr_gates_exit_code();
                println!(
                    "{{\"verdict\":\"HOLD\",\"trip_cause\":{},\"exit_code\":{},\"detail\":\"{}\"}}",
                    e.code, code, e.detail
                );
                worst_exit = worst_exit.max(code);
                continue;
            }
        };
        match db.execute_query(&ir) {
            Ok(res) => {
                let unclass = (res.wall_ms - res.planning_ms - res.execution_ms).max(0.0);
                let nodes: Vec<String> = res.plan_nodes.iter().map(|s| format!("\"{}\"", s)).collect();
                let ids: Vec<String> = res.row_ids.iter().take(16).map(|id| id.to_string()).collect();
                println!(
                    "{{\"verdict\":\"ALLOW\",\"trip_cause\":0,\"exit_code\":0,\"epoch\":{},\"verified_hit_count\":{},\"planning_ms\":{:.4},\"execution_ms\":{:.4},\"wall_ms\":{:.4},\"unclassified_overhead_ms\":{:.4},\"total_chunks\":{},\"pruned_chunks\":{},\"plan_nodes\":[{}],\"row_ids_sample\":[{}]}}",
                    res.epoch,
                    res.verified_hit_count,
                    res.planning_ms,
                    res.execution_ms,
                    res.wall_ms,
                    unclass,
                    res.total_chunks,
                    res.pruned_chunks,
                    nodes.join(","),
                    ids.join(",")
                );
            }
            Err(e) => {
                let code = e.yr_gates_exit_code();
                println!(
                    "{{\"verdict\":\"HOLD\",\"trip_cause\":{},\"exit_code\":{},\"detail\":\"{}\"}}",
                    e.code, code, e.detail
                );
                worst_exit = worst_exit.max(code);
            }
        }
    }
    worst_exit
}

fn run_mode_b_server(data_dir: PathBuf, listen_addr: &str, max_conns: Option<usize>) -> i32 {
    let db = match AtgDatabase::open_or_create(&data_dir) {
        Ok(d) => Arc::new(d),
        Err(e) => {
            eprintln!("AtgreSQL Mode B open failed: {:?}", e);
            return e.yr_gates_exit_code();
        }
    };
    let listener = match TcpListener::bind(listen_addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("AtgreSQL Mode B bind {} failed: {}", listen_addr, e);
            return 13;
        }
    };
    println!(
        "{{\"mode\":\"PG_WIRE_V3\",\"listen\":\"{}\",\"status\":\"READY\"}}",
        listen_addr
    );
    let _ = io::stdout().flush();

    let mut served = 0usize;
    let mut handles = Vec::new();
    for stream_res in listener.incoming() {
        match stream_res {
            Ok(stream) => {
                let db_ref = Arc::clone(&db);
                // R024_P0_08: isolate every client connection in its own thread so malformed frames
                // never block or desynchronize healthy clients.
                handles.push(std::thread::spawn(move || {
                    let _ = serve_pg_wire_connection(stream, &db_ref);
                }));
                served += 1;
                if let Some(max_c) = max_conns {
                    if served >= max_c {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    for h in handles {
        let _ = h.join();
    }
    0
}

fn run_selftest(base_dir: PathBuf) -> Result<(), String> {
    let test_dir = base_dir.join("selftest_db");
    let _ = fs::remove_dir_all(&test_dir);
    let db = Arc::new(AtgDatabase::open_or_create(&test_dir).map_err(|e| format!("{e:?}"))?);

    // -----------------------------------------------------------------------
    // G_BUILD_02: MVCC (SWMR concurrent reads + INSERT/UPDATE/DELETE/ROLLBACK/COMPACT)
    //             + Crash Recovery + Fail-Closed corruption checks
    // -----------------------------------------------------------------------
    let initial = generate_deterministic_records(500);
    let m1 = db.insert_batch(&initial).map_err(|e| format!("insert1: {e:?}"))?;
    assert_eq!(m1.total_rows, 500);

    let q = AtgQueryIR {
        table_id: 1,
        qxmin: 0.0,
        qymin: 0.0,
        qxmax: 50.0,
        qymax: 50.0,
        qsrid: 4326,
        attr_mask_all: 0,
        attr_mask_any: 0,
        strict_nan_hold: true,
        max_stale_epochs: 100,
        limit: None,
        projection: ProjectionMode::RowIdOnly,
        force_scalar: false,
        pinned_epoch: None,
        max_result_buffer_bytes: atgresql_core::DEFAULT_MAX_RESULT_BUFFER_BYTES,
        disable_zonemap: false,
    };
    let r1 = db.execute_query(&q).map_err(|e| format!("q1: {e:?}"))?;
    assert!(r1.verified_hit_count > 0);

    // Concurrent SWMR reader threads while single writer performs UPDATE + DELETE + ROLLBACK
    let db_r = Arc::clone(&db);
    let reader_handle = std::thread::spawn(move || {
        for _ in 0..20 {
            let res = db_r.execute_query(&q).unwrap();
            assert!(res.verified_hit_count > 0);
        }
    });

    // DELETE first hit row_id
    let del_id = r1.row_ids[0];
    let _m2 = db.delete_row_ids(&[del_id]).map_err(|e| format!("delete: {e:?}"))?;
    let r2 = db.execute_query(&q).map_err(|e| format!("q2: {e:?}"))?;
    assert_eq!(r2.verified_hit_count, r1.verified_hit_count - 1);

    // UPDATE second hit row_id to move outside [0..50]
    let upd_id = r1.row_ids[1];
    let replacement = StoredRecord {
        row_id: 999999,
        xmin: 90.0,
        ymin: 90.0,
        xmax: 90.01,
        ymax: 90.01,
        srid: 4326,
        attr_mask: 0x03,
        row_flags: 0,
        payload: vec![1, 2, 3, 4],
    };
    let _m3 = db.update_row(upd_id, replacement).map_err(|e| format!("update: {e:?}"))?;
    let r3 = db.execute_query(&q).map_err(|e| format!("q3: {e:?}"))?;
    assert_eq!(r3.verified_hit_count, r1.verified_hit_count - 2);

    // ROLLBACK (manifest unchanged)
    let m_rb = db.rollback_staged().map_err(|e| format!("rb: {e:?}"))?;
    assert_eq!(m_rb.epoch, 3);

    // Offline COMPACTION (strips 2 tombstones, hit count remains identical!)
    let m4 = db.compact().map_err(|e| format!("compact: {e:?}"))?;
    assert_eq!(m4.total_rows, 499); // 500 - 2 tombstones + 1 update row
    let r4 = db.execute_query(&q).map_err(|e| format!("q4: {e:?}"))?;
    assert_eq!(r4.verified_hit_count, r3.verified_hit_count);

    reader_handle.join().unwrap();

    // WAL crash recovery check
    let rec_epoch = db.verify_wal_and_recover().map_err(|e| format!("wal: {e:?}"))?;
    assert_eq!(rec_epoch, m4.epoch);

    // Fail-Closed corruption checks:
    // (a) Header 1-bit flip -> TRIP_CHECKSUM_MISMATCH (105)
    let seg8 = db.atg8_path(m4.epoch);
    let orig8 = fs::read(&seg8).unwrap();
    {
        let mut f = OpenOptions::new().write(true).open(&seg8).unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(&[orig8[0] ^ 0x01]).unwrap();
    }
    assert_eq!(db.execute_query(&q).unwrap_err().code, TRIP_CHECKSUM_MISMATCH);
    fs::write(&seg8, &orig8).unwrap();

    // (b) Truncated .atg8 file -> TRIP_TRUNCATED_OR_MISALIGNED_PAGE (107)
    {
        let f = OpenOptions::new().write(true).open(&seg8).unwrap();
        f.set_len(orig8.len() as u64 - 10).unwrap();
    }
    assert_eq!(
        db.execute_query(&q).unwrap_err().code,
        TRIP_TRUNCATED_OR_MISALIGNED_PAGE
    );
    fs::write(&seg8, &orig8).unwrap();

    // (c) Payload corruption on LateMaterialize -> TRIP_CHECKSUM_MISMATCH (105)
    let segp = db.atgp_path(m4.epoch);
    let origp = fs::read(&segp).unwrap();
    {
        let mut f = OpenOptions::new().write(true).open(&segp).unwrap();
        f.seek(SeekFrom::Start(32)).unwrap();
        f.write_all(&[origp[32] ^ 0xFF]).unwrap();
    }
    let mut q_lm = q;
    q_lm.projection = ProjectionMode::LateMaterialize;
    assert_eq!(
        db.execute_query(&q_lm).unwrap_err().code,
        TRIP_CHECKSUM_MISMATCH
    );
    fs::write(&segp, &origp).unwrap();

    // (d) Epoch expired -> TRIP_EPOCH_EXPIRED (104)
    let mut pg_old = [0u8; PAGE_BYTES];
    pg_old.copy_from_slice(&orig8[0..PAGE_BYTES]);
    let old_err = atgresql_core::validate_page_header(&pg_old, m4.epoch + 500, 10).unwrap_err();
    assert_eq!(old_err.code, TRIP_EPOCH_EXPIRED);

    // (e) ZoneMap .atgz 1-bit flip -> TRIP_CHECKSUM_MISMATCH (105) Fail-Closed (G_R026_02)
    let segz = db.atgz_path(m4.epoch);
    let origz = fs::read(&segz).unwrap();
    {
        let mut f = OpenOptions::new().write(true).open(&segz).unwrap();
        f.seek(SeekFrom::Start(32)).unwrap();
        f.write_all(&[origz[32] ^ 0x01]).unwrap();
    }
    assert_eq!(db.execute_query(&q).unwrap_err().code, TRIP_CHECKSUM_MISMATCH);
    fs::write(&segz, &origz).unwrap();

    println!("G_BUILD_02_MVCC_AND_CRASH_RECOVERY: PASS");

    // -----------------------------------------------------------------------
    // G_BUILD_03: Spatial (U04 9-dim + WKB/EWKB/WKT round-trip + R021 Parity)
    // -----------------------------------------------------------------------
    // WKT -> EWKB -> ParsedGeometry -> WKT round-trip + BBox extraction
    for wkt in &[
        "SRID=4326;POINT(12.5 34.25)",
        "SRID=4326;LINESTRING(0 0, 10 5, 20 15)",
        "SRID=4326;POLYGON((0 0, 10 0, 10 10, 0 10, 0 0))",
        "SRID=4326;POINT EMPTY",
    ] {
        let g1 = parse_ewkt(wkt).map_err(|e| format!("wkt {wkt}: {e:?}"))?;
        let wkb = encode_ewkb(&g1).map_err(|e| format!("ewkb enc: {e:?}"))?;
        let g2 = parse_ewkb(&wkb).map_err(|e| format!("ewkb dec: {e:?}"))?;
        assert_eq!(g1.srid, g2.srid);
        assert_eq!(g1.is_empty(), g2.is_empty());
        assert_eq!(format_ewkt(&g1), format_ewkt(&g2));
        if !g1.is_empty() {
            assert!(g2.extract_bbox().unwrap().is_some());
        }
    }

    // U04 9-dim edge cases: SRID mismatch (101), NaN (102), Inverted BBox (106), EMPTY
    let rows_ok = vec![RowInput {
        row_id: 1,
        xmin: 1.0,
        ymin: 1.0,
        xmax: 2.0,
        ymax: 2.0,
        srid: 4326,
        attr_mask: 1,
        payload_offset: 0,
        payload_len: 0,
        row_flags: 0,
    }];
    let p_base = encode_atg8_v2_page(&rows_ok, 1, 1, 0).unwrap();
    let hdr_ok = atgresql_core::validate_page_header(&p_base, 1, 10).unwrap();

    // SRID mismatch with EMPTY -> ALWAYS HOLD 101
    let mut rows_srid = rows_ok.clone();
    rows_srid[0].srid = 3857;
    rows_srid[0].row_flags = FLAG_IS_EMPTY;
    let p_srid = encode_atg8_v2_page(&rows_srid, 1, 1, 0).unwrap();
    let h_srid = atgresql_core::validate_page_header(&p_srid, 1, 10).unwrap();
    assert_eq!(
        atgresql_storage::simd_avx2::filter_page_soa_dispatched(&p_srid, &h_srid, &q)
            .unwrap_err()
            .code,
        TRIP_SRID_MISMATCH
    );

    // NaN -> HOLD 102
    let mut rows_nan = rows_ok.clone();
    rows_nan[0].xmin = f64::NAN;
    let p_nan = encode_atg8_v2_page(&rows_nan, 1, 1, 0).unwrap();
    let h_nan = atgresql_core::validate_page_header(&p_nan, 1, 10).unwrap();
    assert_eq!(
        atgresql_storage::simd_avx2::filter_page_soa_dispatched(&p_nan, &h_nan, &q)
            .unwrap_err()
            .code,
        TRIP_NON_FINITE_COORD
    );

    // Inverted BBox -> HOLD 106
    let mut rows_inv = rows_ok.clone();
    rows_inv[0].xmin = 10.0;
    rows_inv[0].xmax = 2.0;
    let p_inv = encode_atg8_v2_page(&rows_inv, 1, 1, 0).unwrap();
    let h_inv = atgresql_core::validate_page_header(&p_inv, 1, 10).unwrap();
    assert_eq!(
        atgresql_storage::simd_avx2::filter_page_soa_dispatched(&p_inv, &h_inv, &q)
            .unwrap_err()
            .code,
        TRIP_INVERTED_BBOX
    );

    // FNV-1a 4-way interleaved bit-exact parity (G_PERF_01) & AVX2 vs Scalar parity (G_PERF_02/05)
    let il = fnv1a_4pages_interleaved(&p_base, &p_srid, &p_nan, &p_inv);
    assert_eq!(il[0], fnv1a_page_scalar(&p_base));
    assert_eq!(il[1], fnv1a_page_scalar(&p_srid));
    assert_eq!(il[2], fnv1a_page_scalar(&p_nan));
    assert_eq!(il[3], fnv1a_page_scalar(&p_inv));

    let mut q_scalar = q;
    q_scalar.force_scalar = true;
    let (m_avx, _) = atgresql_storage::simd_avx2::filter_page_soa_dispatched(&p_base, &hdr_ok, &q).unwrap();
    let (m_sc, _) = atgresql_storage::simd_avx2::filter_page_soa_dispatched(&p_base, &hdr_ok, &q_scalar).unwrap();
    assert_eq!(m_avx, m_sc);

    // Unused imports guard
    let mut dummy = p_base;
    write_i32_le(&mut dummy, OFF_SRID, 4326);
    assert_eq!(FLAG_IS_TOMBSTONE, 0x10);

    let _ = fs::remove_dir_all(&test_dir);
    println!("G_BUILD_03_SPATIAL_AND_PARITY: PASS");
    Ok(())
}

fn main() {
    install_fail_closed_panic_hook();
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: atgresql <init-bench|ipc|serve|selftest> --data-dir <dir> [--rows N] [--listen addr]");
        process::exit(11);
    }

    let data_dir = PathBuf::from(
        get_arg(&args, "--data-dir").unwrap_or_else(|| "./atgresql_data".to_string()),
    );

    match args[1].as_str() {
        "init-bench" => {
            let rows: usize = get_arg(&args, "--rows")
                .and_then(|s| s.parse().ok())
                .unwrap_or(100_000);
            let use_zorder = args.iter().any(|a| a == "--zorder");
            let db = AtgDatabase::open_or_create(&data_dir).unwrap_or_else(|e| {
                eprintln!("init-bench open failed: {:?}", e);
                process::exit(e.yr_gates_exit_code());
            });
            let mut recs = generate_deterministic_records(rows);
            if use_zorder {
                recs.sort_unstable_by_key(|r| (atgresql_core::morton_key_2d(r.xmin, r.ymin), r.row_id));
            }
            let m = db.replace_all_bulk(&recs).unwrap_or_else(|e| {
                eprintln!("init-bench bulk write failed: {:?}", e);
                process::exit(e.yr_gates_exit_code());
            });
            println!(
                "{{\"status\":\"OK\",\"epoch\":{},\"total_rows\":{},\"total_pages\":{},\"zorder\":{}}}",
                m.epoch, m.total_rows, m.total_pages, use_zorder
            );
        }
        "ipc" => {
            let code = run_mode_a_ipc(data_dir);
            process::exit(code);
        }
        "serve" => {
            let listen = get_arg(&args, "--listen").unwrap_or_else(|| "127.0.0.1:5433".to_string());
            let max_conns = get_arg(&args, "--max-conns").and_then(|s| s.parse::<usize>().ok());
            let code = run_mode_b_server(data_dir, &listen, max_conns);
            process::exit(code);
        }
        "hold-pin" => {
            // REM_01 test helper: acquires real OS kernel LOCK_SH on seg_<epoch>.pin and holds for --sleep-ms
            let epoch: u64 = get_arg(&args, "--epoch").and_then(|s| s.parse().ok()).unwrap_or(1);
            let sleep_ms: u64 = get_arg(&args, "--sleep-ms").and_then(|s| s.parse().ok()).unwrap_or(5000);
            let db = AtgDatabase::open_or_create(&data_dir).unwrap_or_else(|e| {
                eprintln!("hold-pin open failed: {:?}", e);
                process::exit(e.yr_gates_exit_code());
            });
            let _guard = db.pin_snapshot(epoch).unwrap_or_else(|e| {
                eprintln!("hold-pin acquire failed: {:?}", e);
                process::exit(e.yr_gates_exit_code());
            });
            println!("{{\"status\":\"PIN_HELD\",\"epoch\":{},\"pid\":{}}}", epoch, process::id());
            let _ = io::stdout().flush();
            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
        }
        "selftest" => {
            if let Err(e) = run_selftest(data_dir) {
                eprintln!("SELFTEST FAILED: {}", e);
                process::exit(12);
            }
        }
        "write-tx" => {
            let tx_id: u64 = get_arg(&args, "--tx-id").and_then(|s| s.parse().ok()).unwrap_or(1);
            let op = get_arg(&args, "--op").unwrap_or_else(|| "insert".to_string());
            let db = AtgDatabase::open_or_create(&data_dir).unwrap_or_else(|e| {
                eprintln!("write-tx open failed: {:?}", e);
                process::exit(e.yr_gates_exit_code());
            });
            let m_res = match op.as_str() {
                "insert" => {
                    let row_id: u64 = get_arg(&args, "--row-id").and_then(|s| s.parse().ok()).unwrap_or(tx_id);
                    let x: f64 = get_arg(&args, "--x").and_then(|s| s.parse().ok()).unwrap_or(10.0);
                    let y: f64 = get_arg(&args, "--y").and_then(|s| s.parse().ok()).unwrap_or(10.0);
                    let pg = ParsedGeometry {
                        srid: Some(4326),
                        has_z: false,
                        has_m: false,
                        geom: Geom::Point(Some((x, y))),
                    };
                    let rec = StoredRecord {
                        row_id,
                        xmin: x,
                        ymin: y,
                        xmax: x + 0.01,
                        ymax: y + 0.01,
                        srid: 4326,
                        attr_mask: 0x03,
                        row_flags: 0,
                        payload: encode_ewkb(&pg).unwrap_or_default(),
                    };
                    db.insert_batch_tx(tx_id, &[rec])
                }
                "delete" => {
                    let row_id: u64 = get_arg(&args, "--row-id").and_then(|s| s.parse().ok()).unwrap_or(1);
                    db.delete_row_ids_tx(tx_id, &[row_id])
                }
                "compact" => db.compact_tx(tx_id),
                _ => {
                    eprintln!("unknown write-tx op: {}", op);
                    process::exit(11);
                }
            };
            match m_res {
                Ok(m) => println!(
                    "{{\"status\":\"COMMIT_ACKNOWLEDGED\",\"tx_id\":{},\"epoch\":{},\"total_rows\":{},\"total_pages\":{}}}",
                    tx_id, m.epoch, m.total_rows, m.total_pages
                ),
                Err(e) => {
                    eprintln!("{{\"status\":\"HOLD\",\"trip_cause\":{},\"detail\":\"{}\"}}", e.code, e.detail);
                    process::exit(e.yr_gates_exit_code());
                }
            }
        }
        "recover" => {
            let db = AtgDatabase::open_or_create(&data_dir).unwrap_or_else(|e| {
                eprintln!("recover open failed: {:?}", e);
                process::exit(e.yr_gates_exit_code());
            });
            match db.verify_wal_and_recover() {
                Ok(ep) => {
                    let (_, ids) = db.dump_live_row_ids().unwrap_or_else(|e| {
                        eprintln!("dump-live failed: {:?}", e);
                        process::exit(e.yr_gates_exit_code());
                    });
                    println!("{{\"status\":\"RECOVERED\",\"epoch\":{},\"live_count\":{}}}", ep, ids.len());
                }
                Err(e) => {
                    eprintln!("{{\"status\":\"HOLD\",\"trip_cause\":{},\"detail\":\"{}\"}}", e.code, e.detail);
                    process::exit(e.yr_gates_exit_code());
                }
            }
        }
        "dump-live" => {
            let db = AtgDatabase::open_or_create(&data_dir).unwrap_or_else(|e| {
                eprintln!("dump-live open failed: {:?}", e);
                process::exit(e.yr_gates_exit_code());
            });
            match db.dump_live_row_ids() {
                Ok((ep, ids)) => {
                    let s: Vec<String> = ids.iter().map(|x| x.to_string()).collect();
                    println!("{{\"epoch\":{},\"live_count\":{},\"row_ids\":[{}]}}", ep, ids.len(), s.join(","));
                }
                Err(e) => {
                    eprintln!("{{\"status\":\"HOLD\",\"trip_cause\":{},\"detail\":\"{}\"}}", e.code, e.detail);
                    process::exit(e.yr_gates_exit_code());
                }
            }
        }
        "suite-e" => {
            // SUITE_E: Parallel error-ordering determinism across workers {1, 2, 4, 8}
            let test_dir = data_dir.join("suite_e_db");
            let _ = fs::remove_dir_all(&test_dir);
            let mut db = AtgDatabase::open_or_create(&test_dir).unwrap();
            let recs = generate_deterministic_records(16384); // 128 pages = 4 chunks
            let m = db.replace_all_bulk(&recs).unwrap();
            let seg8 = db.atg8_path(m.epoch);
            let orig = fs::read(&seg8).unwrap();

            // Inject TWO concurrent faults: page 35 (chunk 1) SRID mismatch (101) AND page 127 (chunk 3) checksum corruption (105)
            // Deterministic total order MUST ALWAYS report page 35 (TRIP_SRID_MISMATCH=101) across workers {1, 2, 4, 8}!
            let mut poisoned = orig.clone();
            let p35_off = 35 * PAGE_BYTES;
            write_i32_le(&mut poisoned[p35_off..p35_off + PAGE_BYTES], OFF_SRID, 3857);
            let p35_chk = fnv1a_page_scalar(&poisoned[p35_off..p35_off + PAGE_BYTES]);
            atgresql_core::write_u64_le(&mut poisoned[p35_off..p35_off + PAGE_BYTES], atgresql_core::OFF_CHECKSUM, p35_chk);
            poisoned[127 * PAGE_BYTES + 8191] ^= 0xFF;
            fs::write(&seg8, &poisoned).unwrap();

            let q = AtgQueryIR {
                table_id: 1,
                qxmin: 0.0,
                qymin: 0.0,
                qxmax: 50.0,
                qymax: 50.0,
                qsrid: 4326,
                attr_mask_all: 0,
                attr_mask_any: 0,
                strict_nan_hold: true,
                max_stale_epochs: 100,
                limit: None,
                projection: ProjectionMode::CountOnly,
                force_scalar: false,
                pinned_epoch: None,
                max_result_buffer_bytes: atgresql_core::DEFAULT_MAX_RESULT_BUFFER_BYTES,
                disable_zonemap: false,
            };
            let mut codes = Vec::new();
            for &w in &[1usize, 2, 4, 8] {
                db.set_workers_override(Some(w));
                let err = db.execute_query(&q).unwrap_err();
                assert_eq!(err.code, TRIP_SRID_MISMATCH, "worker={w} reported wrong error {}", err.code);
                codes.push(format!("\"{}\":{}", w, err.code));
            }
            let _ = fs::remove_dir_all(&test_dir);
            println!("{{\"suite\":\"SUITE_E\",\"expected_min_page_seq\":35,\"expected_trip\":101,\"worker_results\":{{{}}},\"status\":\"PASS\"}}", codes.join(","));
        }
        _ => {
            eprintln!("Unknown subcommand: {}", args[1]);
            process::exit(11);
        }
    }
}
