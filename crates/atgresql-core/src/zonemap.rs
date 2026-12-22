//! ATG8 v2 Chunk ZoneMap Codec (`seg_<epoch>.atgz`) — OPT_03 (Zero False Negatives).
//! 32-byte file header + N * 48-byte ChunkZoneEntry (1 entry per 256KB / 32-page chunk).

use alloc::vec::Vec;

use crate::page::{
    fnv1a_64_bytes, read_f64_le, read_i32_le, read_u32_le, read_u64_le, write_f64_le, write_i32_le,
    write_u32_le, write_u64_le,
};
use crate::trip::{TripError, TRIP_CHECKSUM_MISMATCH, TRIP_INVALID_HEADER};

pub const ATGZ_HDR_BYTES: usize = 48;
pub const ATGZ_ENTRY_BYTES: usize = 48;

pub const ZONE_FLAG_MIXED_SRID: u32 = 0x01;
pub const ZONE_FLAG_HAS_EMPTY: u32 = 0x02;
pub const ZONE_FLAG_HAS_INVALID: u32 = 0x04;
pub const ZONE_FLAG_EMPTY_CHUNK: u32 = 0x08;
pub const ZONE_FLAG_FINAL_PARTIAL: u32 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChunkZoneEntry {
    pub xmin: f64,
    pub ymin: f64,
    pub xmax: f64,
    pub ymax: f64,
    pub srid: i32,
    pub flags: u32,
}

impl ChunkZoneEntry {
    /// Strict zero-false-negative pruning predicate:
    /// NEVER prune if chunk has mixed SRID, invalid coords/inverted bbox, or differing SRID
    /// (so SRID mismatch / NaN / inverted BBox ALWAYS execute full validation and trigger HOLD).
    #[inline]
    pub fn can_prune(&self, qxmin: f64, qymin: f64, qxmax: f64, qymax: f64, qsrid: i32) -> bool {
        if (self.flags
            & (ZONE_FLAG_MIXED_SRID
                | ZONE_FLAG_HAS_EMPTY
                | ZONE_FLAG_HAS_INVALID
                | ZONE_FLAG_FINAL_PARTIAL))
            != 0
        {
            return false;
        }
        if (self.flags & ZONE_FLAG_EMPTY_CHUNK) != 0 {
            return true;
        }
        if self.srid != qsrid {
            // Must NOT skip: row SRID mismatch MUST trigger TRIP_SRID_MISMATCH (101)
            return false;
        }
        self.xmax < qxmin || qxmax < self.xmin || self.ymax < qymin || qymax < self.ymin
    }
}

pub fn encode_zonemap(epoch: u64, segment_digest: u64, entries: &[ChunkZoneEntry]) -> Vec<u8> {
    let total = ATGZ_HDR_BYTES + entries.len() * ATGZ_ENTRY_BYTES;
    let mut buf = alloc::vec![0u8; total];
    buf[0..4].copy_from_slice(b"ATGZ");
    write_u32_le(&mut buf, 4, 2); // version 2
    write_u64_le(&mut buf, 8, epoch);
    // [16..24] checksum
    write_u64_le(&mut buf, 24, entries.len() as u64);
    write_u64_le(&mut buf, 32, segment_digest);
    write_u64_le(&mut buf, 40, 0);

    for (i, e) in entries.iter().enumerate() {
        let off = ATGZ_HDR_BYTES + i * ATGZ_ENTRY_BYTES;
        write_f64_le(&mut buf, off, e.xmin);
        write_f64_le(&mut buf, off + 8, e.ymin);
        write_f64_le(&mut buf, off + 16, e.xmax);
        write_f64_le(&mut buf, off + 24, e.ymax);
        write_i32_le(&mut buf, off + 32, e.srid);
        write_u32_le(&mut buf, off + 36, e.flags);
        write_u64_le(&mut buf, off + 40, 0);
    }

    let mut chk_buf = Vec::with_capacity(total - 8);
    chk_buf.extend_from_slice(&buf[0..16]);
    chk_buf.extend_from_slice(&buf[24..]);
    let chk = fnv1a_64_bytes(&chk_buf);
    write_u64_le(&mut buf, 16, chk);
    buf
}

pub fn decode_zonemap(
    buf: &[u8],
    expected_epoch: u64,
    expected_segment_digest: u64,
) -> Result<Vec<ChunkZoneEntry>, TripError> {
    if buf.len() < ATGZ_HDR_BYTES || &buf[0..4] != b"ATGZ" || read_u32_le(buf, 4) != 2 {
        return Err(TripError::new(TRIP_INVALID_HEADER, "invalid .atgz header"));
    }
    let stored_chk = read_u64_le(buf, 16);
    let mut chk_buf = Vec::with_capacity(buf.len() - 8);
    chk_buf.extend_from_slice(&buf[0..16]);
    chk_buf.extend_from_slice(&buf[24..]);
    if fnv1a_64_bytes(&chk_buf) != stored_chk {
        return Err(TripError::new(
            TRIP_CHECKSUM_MISMATCH,
            "zonemap .atgz FNV-1a checksum mismatch",
        ));
    }
    let epoch = read_u64_le(buf, 8);
    if epoch != expected_epoch {
        return Err(TripError::new(
            crate::trip::TRIP_EPOCH_EXPIRED,
            "stale zonemap .atgz epoch mismatch",
        ));
    }
    let seg_digest = read_u64_le(buf, 32);
    if expected_segment_digest != 0 && seg_digest != expected_segment_digest {
        return Err(TripError::new(
            TRIP_CHECKSUM_MISMATCH,
            "zonemap .atgz segment digest mismatch",
        ));
    }
    let count = read_u64_le(buf, 24) as usize;
    if ATGZ_HDR_BYTES + count * ATGZ_ENTRY_BYTES != buf.len() {
        return Err(TripError::new(TRIP_INVALID_HEADER, "zonemap size mismatch"));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = ATGZ_HDR_BYTES + i * ATGZ_ENTRY_BYTES;
        out.push(ChunkZoneEntry {
            xmin: read_f64_le(buf, off),
            ymin: read_f64_le(buf, off + 8),
            xmax: read_f64_le(buf, off + 16),
            ymax: read_f64_le(buf, off + 24),
            srid: read_i32_le(buf, off + 32),
            flags: read_u32_le(buf, off + 36),
        });
    }
    Ok(out)
}

/// 2D Morton (Z-order) interleaving key for normalized [0, 100] coordinates -> spatial locality.
#[inline]
pub fn morton_key_2d(x: f64, y: f64) -> u64 {
    let qx = ((x.clamp(0.0, 100.0) / 100.0) * 65535.0) as u32;
    let qy = ((y.clamp(0.0, 100.0) / 100.0) * 65535.0) as u32;
    (part1by1(qx) | (part1by1(qy) << 1)) as u64
}

#[inline]
fn part1by1(mut n: u32) -> u32 {
    n &= 0x0000_FFFF;
    n = (n ^ (n << 8)) & 0x00FF_00FF;
    n = (n ^ (n << 4)) & 0x0F0F_0F0F;
    n = (n ^ (n << 2)) & 0x3333_3333;
    n = (n ^ (n << 1)) & 0x5555_5555;
    n
}
