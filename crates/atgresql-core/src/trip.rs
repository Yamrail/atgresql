//! Unified TripCause, Verdict, SQLSTATE, and yr-gates exit code contract.

pub const ATG_VERDICT_ALLOW: u8 = 0;
pub const ATG_VERDICT_HOLD: u8 = 1;

pub const TRIP_NONE: u16 = 0;
pub const TRIP_SRID_MISMATCH: u16 = 101;
pub const TRIP_NON_FINITE_COORD: u16 = 102;
pub const TRIP_NULL_PTR_OR_LEN: u16 = 103;
pub const TRIP_EPOCH_EXPIRED: u16 = 104;
pub const TRIP_CHECKSUM_MISMATCH: u16 = 105;
pub const TRIP_INVERTED_BBOX: u16 = 106;
pub const TRIP_TRUNCATED_OR_MISALIGNED_PAGE: u16 = 107;
pub const TRIP_INVALID_HEADER: u16 = 108;
pub const TRIP_MALFORMED_WKB_OR_WKT: u16 = 201;
pub const TRIP_UNSUPPORTED_GEOM_TYPE: u16 = 202;
pub const TRIP_PAYLOAD_OUT_OF_BOUNDS: u16 = 203;
pub const TRIP_WAL_CORRUPT_OR_TORN: u16 = 204;
pub const TRIP_MANIFEST_INVALID: u16 = 205;
pub const TRIP_WRITER_LOCK_CONTENTION: u16 = 206;
pub const TRIP_IO_ERROR: u16 = 207;
pub const TRIP_UNSUPPORTED_SQL_OR_WIRE: u16 = 208;
pub const TRIP_SQL_SYNTAX_ERROR: u16 = 209;
pub const TRIP_TABLE_OR_COL_NOT_FOUND: u16 = 210;
pub const TRIP_RUNTIME_PANIC_OR_SIGNAL: u16 = 211;
pub const TRIP_RESULT_BUFFER_EXCEEDED: u16 = 212;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TripError {
    pub code: u16,
    pub detail: &'static str,
}

impl TripError {
    #[inline]
    pub const fn new(code: u16, detail: &'static str) -> Self {
        Self { code, detail }
    }

    #[inline]
    pub const fn yr_gates_exit_code(self) -> i32 {
        match self.code {
            TRIP_NONE => 0,
            TRIP_WRITER_LOCK_CONTENTION => 10,
            TRIP_SRID_MISMATCH
            | TRIP_NON_FINITE_COORD
            | TRIP_EPOCH_EXPIRED
            | TRIP_INVERTED_BBOX
            | TRIP_MALFORMED_WKB_OR_WKT
            | TRIP_UNSUPPORTED_GEOM_TYPE
            | TRIP_UNSUPPORTED_SQL_OR_WIRE
            | TRIP_SQL_SYNTAX_ERROR
            | TRIP_TABLE_OR_COL_NOT_FOUND
            | TRIP_RESULT_BUFFER_EXCEEDED => 11,
            TRIP_NULL_PTR_OR_LEN
            | TRIP_CHECKSUM_MISMATCH
            | TRIP_TRUNCATED_OR_MISALIGNED_PAGE
            | TRIP_INVALID_HEADER
            | TRIP_PAYLOAD_OUT_OF_BOUNDS
            | TRIP_WAL_CORRUPT_OR_TORN
            | TRIP_MANIFEST_INVALID => 12,
            _ => 13,
        }
    }

    #[inline]
    pub const fn pg_sqlstate(self) -> &'static str {
        match self.code {
            TRIP_NONE => "00000",
            TRIP_SRID_MISMATCH | TRIP_NULL_PTR_OR_LEN | TRIP_INVERTED_BBOX => "22023",
            TRIP_NON_FINITE_COORD | TRIP_MALFORMED_WKB_OR_WKT => "22P02",
            TRIP_EPOCH_EXPIRED => "40001",
            TRIP_CHECKSUM_MISMATCH
            | TRIP_TRUNCATED_OR_MISALIGNED_PAGE
            | TRIP_INVALID_HEADER
            | TRIP_PAYLOAD_OUT_OF_BOUNDS
            | TRIP_WAL_CORRUPT_OR_TORN
            | TRIP_MANIFEST_INVALID => "XX001",
            TRIP_UNSUPPORTED_GEOM_TYPE | TRIP_UNSUPPORTED_SQL_OR_WIRE => "0A000",
            TRIP_WRITER_LOCK_CONTENTION => "55P03",
            TRIP_IO_ERROR => "58030",
            TRIP_SQL_SYNTAX_ERROR => "42601",
            TRIP_TABLE_OR_COL_NOT_FOUND => "42P01",
            TRIP_RESULT_BUFFER_EXCEEDED => "53200",
            _ => "XX000",
        }
    }
}
