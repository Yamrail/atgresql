//! Safe runtime-dispatched AVX2 SoA batch filter wrapper (with Scalar fallback to atgresql-core).

use atgresql_core::{
    filter_page_soa_scalar, read_i32_le, read_u64_le, AtgQueryIR, PageHeader, TripError,
    FLAG_IS_EMPTY, FLAG_IS_TOMBSTONE, OFF_ATTR_MASK, OFF_ROW_FLAGS, OFF_SRID, OFF_XMAX, OFF_XMIN,
    OFF_YMAX, OFF_YMIN, TRIP_INVALID_HEADER, TRIP_INVERTED_BBOX, TRIP_NON_FINITE_COORD,
    TRIP_SRID_MISMATCH,
};

/// Safe entry point: dispatches to AVX2 when available and not forced to scalar;
/// otherwise delegates to authoritative `#![forbid(unsafe_code)]` scalar oracle.
#[inline]
pub fn filter_page_soa_dispatched(
    page: &[u8],
    hdr: &PageHeader,
    q: &AtgQueryIR,
) -> Result<(u128, bool), TripError> {
    #[cfg(target_arch = "x86_64")]
    {
        if !q.force_scalar && is_x86_feature_detected!("avx2") {
            let mask = unsafe { filter_page_soa_avx2(page, hdr, q)? };
            return Ok((mask, true));
        }
    }
    let mask = filter_page_soa_scalar(page, hdr, q)?;
    Ok((mask, false))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn filter_page_soa_avx2(
    page: &[u8],
    hdr: &PageHeader,
    q: &AtgQueryIR,
) -> Result<u128, TripError> {
    use std::arch::x86_64::*;

    let mut hit_mask: u128 = 0;
    let v_qxmin = _mm256_set1_pd(q.qxmin);
    let v_qymin = _mm256_set1_pd(q.qymin);
    let v_qxmax = _mm256_set1_pd(q.qxmax);
    let v_qymax = _mm256_set1_pd(q.qymax);
    let v_qsrid = _mm_set1_epi32(q.qsrid);
    let v_abs_mask = _mm256_castsi256_pd(_mm256_set1_epi64x(0x7fff_ffff_ffff_ffffu64 as i64));
    let v_inf = _mm256_set1_pd(f64::INFINITY);

    let full_groups = hdr.row_count / 4;
    let base_ptr = page.as_ptr();

    for g in 0..full_groups {
        let i = g * 4;
        let f0 = *base_ptr.add(OFF_ROW_FLAGS + i);
        let f1 = *base_ptr.add(OFF_ROW_FLAGS + i + 1);
        let f2 = *base_ptr.add(OFF_ROW_FLAGS + i + 2);
        let f3 = *base_ptr.add(OFF_ROW_FLAGS + i + 3);
        let row_tomb_bits = (((f0 & FLAG_IS_TOMBSTONE) != 0) as u32)
            | ((((f1 & FLAG_IS_TOMBSTONE) != 0) as u32) << 1)
            | ((((f2 & FLAG_IS_TOMBSTONE) != 0) as u32) << 2)
            | ((((f3 & FLAG_IS_TOMBSTONE) != 0) as u32) << 3);
        let hdr_tomb_bits = ((hdr.tombstone_mask >> i) & 0xF) as u32;
        if row_tomb_bits != hdr_tomb_bits {
            return Err(TripError::new(
                TRIP_INVALID_HEADER,
                "tombstone_mask mismatch vs row_flags",
            ));
        }
        let non_tomb_bits = (!hdr_tomb_bits) & 0xF;
        if non_tomb_bits == 0 {
            continue;
        }

        let v_srid = _mm_loadu_si128(base_ptr.add(OFF_SRID + i * 4) as *const __m128i);
        let v_srid_eq = _mm_cmpeq_epi32(v_srid, v_qsrid);
        let srid_eq_mask = _mm_movemask_ps(_mm_castsi128_ps(v_srid_eq)) as u32;
        if (srid_eq_mask & non_tomb_bits) != non_tomb_bits {
            return Err(TripError::new(
                TRIP_SRID_MISMATCH,
                "row SRID differs from query SRID",
            ));
        }

        let empty_bits = (((f0 & FLAG_IS_EMPTY) != 0) as u32)
            | ((((f1 & FLAG_IS_EMPTY) != 0) as u32) << 1)
            | ((((f2 & FLAG_IS_EMPTY) != 0) as u32) << 2)
            | ((((f3 & FLAG_IS_EMPTY) != 0) as u32) << 3);
        let active_bits = non_tomb_bits & (!empty_bits);
        if active_bits == 0 {
            continue;
        }

        let vx0 = _mm256_loadu_pd(base_ptr.add(OFF_XMIN + i * 8) as *const f64);
        let vy0 = _mm256_loadu_pd(base_ptr.add(OFF_YMIN + i * 8) as *const f64);
        let vx1 = _mm256_loadu_pd(base_ptr.add(OFF_XMAX + i * 8) as *const f64);
        let vy1 = _mm256_loadu_pd(base_ptr.add(OFF_YMAX + i * 8) as *const f64);

        let fin_x0 = _mm256_cmp_pd::<_CMP_LT_OQ>(_mm256_and_pd(vx0, v_abs_mask), v_inf);
        let fin_y0 = _mm256_cmp_pd::<_CMP_LT_OQ>(_mm256_and_pd(vy0, v_abs_mask), v_inf);
        let fin_x1 = _mm256_cmp_pd::<_CMP_LT_OQ>(_mm256_and_pd(vx1, v_abs_mask), v_inf);
        let fin_y1 = _mm256_cmp_pd::<_CMP_LT_OQ>(_mm256_and_pd(vy1, v_abs_mask), v_inf);
        let fin_mask = _mm256_movemask_pd(_mm256_and_pd(
            _mm256_and_pd(fin_x0, fin_y0),
            _mm256_and_pd(fin_x1, fin_y1),
        )) as u32;

        let ord_x = _mm256_cmp_pd::<_CMP_LE_OQ>(vx0, vx1);
        let ord_y = _mm256_cmp_pd::<_CMP_LE_OQ>(vy0, vy1);
        let ord_mask = _mm256_movemask_pd(_mm256_and_pd(ord_x, ord_y)) as u32;

        let valid_geom_mask = fin_mask & ord_mask;
        if (valid_geom_mask & active_bits) != active_bits && q.strict_nan_hold {
            for lane in 0..4 {
                if ((active_bits >> lane) & 1) == 0 {
                    continue;
                }
                if ((fin_mask >> lane) & 1) == 0 {
                    return Err(TripError::new(
                        TRIP_NON_FINITE_COORD,
                        "non-finite row BBox coordinate",
                    ));
                }
                if ((ord_mask >> lane) & 1) == 0 {
                    return Err(TripError::new(
                        TRIP_INVERTED_BBOX,
                        "inverted row BBox (min > max)",
                    ));
                }
            }
        }

        let ov_x0 = _mm256_cmp_pd::<_CMP_GE_OQ>(vx1, v_qxmin);
        let ov_x1 = _mm256_cmp_pd::<_CMP_GE_OQ>(v_qxmax, vx0);
        let ov_y0 = _mm256_cmp_pd::<_CMP_GE_OQ>(vy1, v_qymin);
        let ov_y1 = _mm256_cmp_pd::<_CMP_GE_OQ>(v_qymax, vy0);
        let ov_all = _mm256_and_pd(_mm256_and_pd(ov_x0, ov_x1), _mm256_and_pd(ov_y0, ov_y1));
        let mut group_hits = (_mm256_movemask_pd(ov_all) as u32) & active_bits & valid_geom_mask;

        if group_hits != 0 && (q.attr_mask_all != 0 || q.attr_mask_any != 0) {
            let mut filtered = 0u32;
            for lane in 0..4 {
                if ((group_hits >> lane) & 1) != 0 {
                    let am = read_u64_le(page, OFF_ATTR_MASK + (i + lane) * 8);
                    let ok_all = (am & q.attr_mask_all) == q.attr_mask_all;
                    let ok_any = q.attr_mask_any == 0 || (am & q.attr_mask_any) != 0;
                    if ok_all && ok_any {
                        filtered |= 1u32 << lane;
                    }
                }
            }
            group_hits = filtered;
        }
        hit_mask |= (group_hits as u128) << i;
    }

    // Scalar tail for row_count % 4 != 0
    for i in (full_groups * 4)..hdr.row_count {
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
        if read_i32_le(page, OFF_SRID + i * 4) != q.qsrid {
            return Err(TripError::new(
                TRIP_SRID_MISMATCH,
                "row SRID differs from query SRID",
            ));
        }
        if (flags & FLAG_IS_EMPTY) != 0 {
            continue;
        }
        let x0 = atgresql_core::read_f64_le(page, OFF_XMIN + i * 8);
        let y0 = atgresql_core::read_f64_le(page, OFF_YMIN + i * 8);
        let x1 = atgresql_core::read_f64_le(page, OFF_XMAX + i * 8);
        let y1 = atgresql_core::read_f64_le(page, OFF_YMAX + i * 8);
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
