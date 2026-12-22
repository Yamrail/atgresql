//! AtgQueryIR & Authoritative Scalar SoA Batch Filter (u128 HitMask, U04 9-dim semantics).

use crate::page::*;
use crate::trip::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionMode {
    CountOnly,
    RowIdOnly,
    LateMaterialize,
}

#[derive(Clone, Copy, Debug)]
pub struct AtgQueryIR {
    pub table_id: u32,
    pub qxmin: f64,
    pub qymin: f64,
    pub qxmax: f64,
    pub qymax: f64,
    pub qsrid: i32,
    pub attr_mask_all: u64,
    pub attr_mask_any: u64,
    pub strict_nan_hold: bool,
    pub max_stale_epochs: u64,
    pub limit: Option<usize>,
    pub projection: ProjectionMode,
    pub force_scalar: bool,
    pub pinned_epoch: Option<u64>,
    pub max_result_buffer_bytes: usize,
    pub disable_zonemap: bool,
}

pub const DEFAULT_MAX_RESULT_BUFFER_BYTES: usize = 16 * 1024 * 1024; // 16 MiB (REM_02)

impl AtgQueryIR {
    pub fn validate(&self) -> Result<bool, TripError> {
        if !(self.qxmin.is_finite()
            && self.qymin.is_finite()
            && self.qxmax.is_finite()
            && self.qymax.is_finite())
        {
            return if self.strict_nan_hold {
                Err(TripError::new(
                    TRIP_NON_FINITE_COORD,
                    "non-finite query BBox coordinate",
                ))
            } else {
                Ok(false)
            };
        }
        if self.qxmin > self.qxmax || self.qymin > self.qymax {
            return if self.strict_nan_hold {
                Err(TripError::new(
                    TRIP_INVERTED_BBOX,
                    "inverted query BBox (min > max)",
                ))
            } else {
                Ok(false)
            };
        }
        Ok(true)
    }
}

/// Authoritative portable scalar SoA filter returning 128-bit HitMask.
pub fn filter_page_soa_scalar(
    page: &[u8],
    hdr: &PageHeader,
    q: &AtgQueryIR,
) -> Result<u128, TripError> {
    let mut hit_mask: u128 = 0;
    for i in 0..hdr.row_count {
        let flags = page[OFF_ROW_FLAGS + i];
        let hdr_tomb = ((hdr.tombstone_mask >> i) & 1) != 0;
        let row_tomb = (flags & FLAG_IS_TOMBSTONE) != 0;
        if hdr_tomb != row_tomb {
            return Err(TripError::new(
                TRIP_INVALID_HEADER,
                "tombstone_mask mismatch vs row_flags",
            ));
        }
        if hdr_tomb {
            continue;
        }
        let srid = read_i32_le(page, OFF_SRID + i * 4);
        if srid != q.qsrid {
            return Err(TripError::new(
                TRIP_SRID_MISMATCH,
                "row SRID differs from query SRID",
            ));
        }
        if (flags & FLAG_IS_EMPTY) != 0 {
            continue;
        }
        let x0 = read_f64_le(page, OFF_XMIN + i * 8);
        let y0 = read_f64_le(page, OFF_YMIN + i * 8);
        let x1 = read_f64_le(page, OFF_XMAX + i * 8);
        let y1 = read_f64_le(page, OFF_YMAX + i * 8);
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            if q.strict_nan_hold {
                return Err(TripError::new(
                    TRIP_NON_FINITE_COORD,
                    "non-finite row BBox coordinate",
                ));
            }
            continue;
        }
        if x0 > x1 || y0 > y1 {
            if q.strict_nan_hold {
                return Err(TripError::new(
                    TRIP_INVERTED_BBOX,
                    "inverted row BBox (min > max)",
                ));
            }
            continue;
        }
        if !(x1 < q.qxmin || q.qxmax < x0 || y1 < q.qymin || q.qymax < y0) {
            let am = read_u64_le(page, OFF_ATTR_MASK + i * 8);
            let ok_all = (am & q.attr_mask_all) == q.attr_mask_all;
            let ok_any = q.attr_mask_any == 0 || (am & q.attr_mask_any) != 0;
            if ok_all && ok_any {
                hit_mask |= 1u128 << i;
            }
        }
    }
    Ok(hit_mask)
}
