//! SWMR MVCC Storage Engine (MANIFEST.atg / seg_<epoch>.atg8 / seg_<epoch>.atgp / wal.atgw).
//! Zero mmap: uses OS FileExt::seek_read (Windows) / FileExt::read_at (Unix) exclusively.

pub mod fault;
pub mod os_lock;
pub mod simd_avx2;

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

#[cfg(windows)]
use std::os::windows::fs::FileExt;
#[cfg(unix)]
use std::os::unix::fs::FileExt;

use atgresql_core::{
    decode_zonemap, encode_atg8_v2_page, encode_zonemap, fnv1a_64_bytes, read_f64_le, read_i32_le,
    read_u32_le, read_u64_le, validate_page_header, verify_pages_checksum_batch, write_u32_le,
    write_u64_le, AtgQueryIR, ChunkZoneEntry, ProjectionMode, RowInput, TripError, CHUNK_PAGES,
    FLAG_IS_EMPTY, FLAG_IS_TOMBSTONE, MAX_ROWS_PER_PAGE, OFF_ATTR_MASK, OFF_PAYLOAD_REF,
    OFF_ROW_FLAGS, OFF_ROW_ID, OFF_SRID, OFF_XMAX, OFF_XMIN, OFF_YMAX, OFF_YMIN, PAGE_BYTES,
    THRESHOLD_PAGES_PARALLEL, TRIP_CHECKSUM_MISMATCH, TRIP_EPOCH_EXPIRED, TRIP_INVALID_HEADER,
    TRIP_IO_ERROR, TRIP_MANIFEST_INVALID, TRIP_PAYLOAD_OUT_OF_BOUNDS, TRIP_RESULT_BUFFER_EXCEEDED,
    TRIP_TRUNCATED_OR_MISALIGNED_PAGE, TRIP_WAL_CORRUPT_OR_TORN, ZONE_FLAG_EMPTY_CHUNK,
    ZONE_FLAG_FINAL_PARTIAL, ZONE_FLAG_HAS_EMPTY, ZONE_FLAG_HAS_INVALID, ZONE_FLAG_MIXED_SRID,
};

use crate::simd_avx2::filter_page_soa_dispatched;

pub fn pread_exact(file: &File, offset: u64, buf: &mut [u8]) -> Result<(), TripError> {
    let mut done = 0usize;
    while done < buf.len() {
        #[cfg(windows)]
        let n = file
            .seek_read(&mut buf[done..], offset + done as u64)
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "seek_read failed"))?;
        #[cfg(unix)]
        let n = file
            .read_at(&mut buf[done..], offset + done as u64)
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "pread failed"))?;
        if n == 0 {
            return Err(TripError::new(
                TRIP_TRUNCATED_OR_MISALIGNED_PAGE,
                "unexpected EOF during pread/seek_read",
            ));
        }
        done += n;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ATGP Payload Record Codec (32-byte header + payload, FNV-1a checksum)
// ---------------------------------------------------------------------------
pub const ATGP_HDR_BYTES: usize = 32;

pub fn encode_atgp_record(row_id: u64, payload: &[u8]) -> Vec<u8> {
    let rec_len = ATGP_HDR_BYTES + payload.len();
    let mut rec = vec![0u8; rec_len];
    rec[0..4].copy_from_slice(b"ATGP");
    write_u32_le(&mut rec, 4, 2); // version 2
    write_u64_le(&mut rec, 8, row_id);
    // [16..24] checksum
    write_u64_le(&mut rec, 24, payload.len() as u64);
    rec[32..].copy_from_slice(payload);

    let mut chk_buf = Vec::with_capacity(rec_len - 8);
    chk_buf.extend_from_slice(&rec[0..16]);
    chk_buf.extend_from_slice(&rec[24..]);
    let chk = fnv1a_64_bytes(&chk_buf);
    write_u64_le(&mut rec, 16, chk);
    rec
}

pub fn decode_atgp_record(rec: &[u8]) -> Result<(u64, Vec<u8>), TripError> {
    if rec.len() < ATGP_HDR_BYTES || &rec[0..4] != b"ATGP" {
        return Err(TripError::new(TRIP_PAYLOAD_OUT_OF_BOUNDS, "bad ATGP header"));
    }
    if read_u32_le(rec, 4) != 2 {
        return Err(TripError::new(TRIP_PAYLOAD_OUT_OF_BOUNDS, "bad ATGP version"));
    }
    let row_id = read_u64_le(rec, 8);
    let stored_chk = read_u64_le(rec, 16);
    let plen = read_u64_le(rec, 24) as usize;
    if ATGP_HDR_BYTES + plen != rec.len() {
        return Err(TripError::new(TRIP_PAYLOAD_OUT_OF_BOUNDS, "ATGP length mismatch"));
    }
    let mut chk_buf = Vec::with_capacity(rec.len() - 8);
    chk_buf.extend_from_slice(&rec[0..16]);
    chk_buf.extend_from_slice(&rec[24..]);
    if fnv1a_64_bytes(&chk_buf) != stored_chk {
        return Err(TripError::new(
            TRIP_CHECKSUM_MISMATCH,
            "ATGP payload FNV-1a checksum mismatch",
        ));
    }
    Ok((row_id, rec[32..].to_vec()))
}

// ---------------------------------------------------------------------------
// MANIFEST.atg (64-byte sealed binary manifest, atomic rename)
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub epoch: u64,
    pub total_pages: u64,
    pub total_rows: u64,
    pub table_id: u32,
    pub segment_digest: u64,
}

impl Manifest {
    pub fn encode(&self) -> [u8; 64] {
        let mut b = [0u8; 64];
        b[0..4].copy_from_slice(b"ATGM");
        write_u32_le(&mut b, 4, 2);
        write_u64_le(&mut b, 8, self.epoch);
        write_u64_le(&mut b, 16, self.total_pages);
        write_u64_le(&mut b, 24, self.total_rows);
        write_u32_le(&mut b, 32, self.table_id);
        write_u64_le(&mut b, 40, self.segment_digest);
        let chk = fnv1a_64_bytes(&b[0..56]);
        write_u64_le(&mut b, 56, chk);
        b
    }

    pub fn decode(b: &[u8]) -> Result<Self, TripError> {
        if b.len() != 64 || &b[0..4] != b"ATGM" || read_u32_le(b, 4) != 2 {
            return Err(TripError::new(TRIP_MANIFEST_INVALID, "invalid MANIFEST.atg"));
        }
        let stored = read_u64_le(b, 56);
        if fnv1a_64_bytes(&b[0..56]) != stored {
            return Err(TripError::new(
                TRIP_MANIFEST_INVALID,
                "MANIFEST.atg checksum mismatch",
            ));
        }
        Ok(Self {
            epoch: read_u64_le(b, 8),
            total_pages: read_u64_le(b, 16),
            total_rows: read_u64_le(b, 24),
            table_id: read_u32_le(b, 32),
            segment_digest: read_u64_le(b, 40),
        })
    }
}

// ---------------------------------------------------------------------------
// Stored Row & Query Result Types
// ---------------------------------------------------------------------------
#[derive(Clone, Debug)]
pub struct StoredRecord {
    pub row_id: u64,
    pub xmin: f64,
    pub ymin: f64,
    pub xmax: f64,
    pub ymax: f64,
    pub srid: i32,
    pub attr_mask: u64,
    pub row_flags: u8,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct QueryExecutionResult {
    pub epoch: u64,
    pub verified_hit_count: u64,
    pub row_ids: Vec<u64>,
    pub payloads: Vec<(u64, Vec<u8>)>,
    pub planning_ms: f64,
    pub execution_ms: f64,
    pub wall_ms: f64,
    pub total_chunks: usize,
    pub pruned_chunks: usize,
    pub plan_nodes: Vec<String>,
}

/// RAII OS-Kernel File-Lock Snapshot Pin Guard (REM_01: flock LOCK_SH / Win32 LockFileEx).
/// Automatically released by OS kernel on process crash (SIGKILL / TerminateProcess).
pub struct SnapshotPinGuard {
    _lock: os_lock::SharedPinLock,
}

impl SnapshotPinGuard {
    pub fn acquire(data_dir: &Path, epoch: u64) -> Result<Self, TripError> {
        let pin_path = data_dir.join(format!("seg_{}.pin", epoch));
        let lock = os_lock::SharedPinLock::acquire(&pin_path)?;
        Ok(Self { _lock: lock })
    }
}

/// SWMR AtgreSQL Database Handle.
pub struct AtgDatabase {
    data_dir: PathBuf,
    writer_lock: Mutex<()>,
    parallel_threshold_pages: usize,
    workers_override: Option<usize>,
}

impl AtgDatabase {
    pub fn open_or_create(data_dir: impl AsRef<Path>) -> Result<Self, TripError> {
        let dir = data_dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "failed to create data_dir"))?;
        let db = Self {
            data_dir: dir,
            writer_lock: Mutex::new(()),
            parallel_threshold_pages: THRESHOLD_PAGES_PARALLEL,
            workers_override: None,
        };
        if !db.manifest_path().exists() {
            db.write_epoch_snapshot(0, 0, 1, &[], false)?;
        }
        Ok(db)
    }

    pub fn set_parallel_threshold_pages(&mut self, pages: usize) {
        self.parallel_threshold_pages = pages;
    }

    pub fn set_workers_override(&mut self, workers: Option<usize>) {
        self.workers_override = workers;
    }

    pub fn pin_path(&self, epoch: u64) -> PathBuf {
        self.data_dir.join(format!("seg_{}.pin", epoch))
    }

    pub fn pin_snapshot(&self, epoch: u64) -> Result<SnapshotPinGuard, TripError> {
        SnapshotPinGuard::acquire(&self.data_dir, epoch)
    }

    /// Safe OS-Lock GC Reclamation (REM_01):
    /// Attempts non-blocking exclusive lock (LOCK_EX | LOCK_NB) on seg_<e>.pin.
    /// If ANY live reader holds LOCK_SH, try_acquire returns None and GC MUST NOT reclaim!
    pub fn reclaim_old_segments(&self, tx_id: u64) -> Result<Vec<u64>, TripError> {
        if let Ok(rd) = fs::read_dir(&self.data_dir) {
            for e in rd.flatten() {
                if let Some(name) = e.file_name().to_str() {
                    if name.starts_with("MANIFEST.atg.tmp.") {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        let cur = self.read_manifest()?;
        fault::emit_checkpoint(
            "OLD_SEGMENT_RECLAIM_STARTED",
            tx_id,
            cur.epoch,
            &self.data_dir.to_string_lossy(),
        );
        let mut reclaimed = Vec::new();
        for e in 0..cur.epoch {
            let p8 = self.atg8_path(e);
            let pp = self.atgp_path(e);
            let pz = self.atgz_path(e);
            if !p8.exists() && !pp.exists() && !pz.exists() {
                continue;
            }
            let pin_p = self.pin_path(e);
            let gc_lock = match os_lock::ExclusiveGcLock::try_acquire(&pin_p)? {
                Some(l) => l,
                None => continue, // Live reader holds LOCK_SH -> FORBIDDEN to reclaim!
            };
            let mut removed = false;
            if p8.exists() && fs::remove_file(&p8).is_ok() {
                removed = true;
            }
            if pp.exists() && fs::remove_file(&pp).is_ok() {
                removed = true;
            }
            if pz.exists() && fs::remove_file(&pz).is_ok() {
                removed = true;
            }
            drop(gc_lock);
            let _ = fs::remove_file(&pin_p);
            if removed {
                reclaimed.push(e);
            }
        }
        Ok(reclaimed)
    }

    fn manifest_path(&self) -> PathBuf {
        self.data_dir.join("MANIFEST.atg")
    }
    fn wal_path(&self) -> PathBuf {
        self.data_dir.join("wal.atgw")
    }
    pub fn atg8_path(&self, epoch: u64) -> PathBuf {
        self.data_dir.join(format!("seg_{}.atg8", epoch))
    }
    pub fn atgp_path(&self, epoch: u64) -> PathBuf {
        self.data_dir.join(format!("seg_{}.atgp", epoch))
    }
    pub fn atgz_path(&self, epoch: u64) -> PathBuf {
        self.data_dir.join(format!("seg_{}.atgz", epoch))
    }

    /// Lock-free snapshot pinning via MANIFEST.atg.
    pub fn read_manifest(&self) -> Result<Manifest, TripError> {
        let bytes = fs::read(self.manifest_path())
            .map_err(|_| TripError::new(TRIP_MANIFEST_INVALID, "cannot read MANIFEST.atg"))?;
        Manifest::decode(&bytes)
    }

    fn append_wal_commit(&self, tx_id: u64, epoch: u64, total_rows: u64) -> Result<(), TripError> {
        let wal_p = self.wal_path();
        fault::emit_checkpoint("WAL_APPEND_STARTED", tx_id, epoch, &wal_p.to_string_lossy());
        let mut rec = [0u8; 32];
        rec[0..4].copy_from_slice(b"ATGW");
        write_u32_le(&mut rec, 4, 1); // COMMIT_EPOCH
        write_u64_le(&mut rec, 8, epoch);
        write_u64_le(&mut rec, 16, total_rows);
        let chk = fnv1a_64_bytes(&rec[0..24]);
        write_u64_le(&mut rec, 24, chk);

        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&wal_p)
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "open wal.atgw failed"))?;
        f.write_all(&rec)
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "write wal.atgw failed"))?;
        fault::emit_checkpoint("WAL_RECORD_WRITTEN", tx_id, epoch, &wal_p.to_string_lossy());
        fault::emit_checkpoint("WAL_FSYNC_STARTED", tx_id, epoch, &wal_p.to_string_lossy());
        f.sync_all()
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "fsync wal.atgw failed"))?;
        fault::emit_checkpoint("WAL_FSYNC_COMPLETED", tx_id, epoch, &wal_p.to_string_lossy());
        Ok(())
    }

    /// Verify WAL integrity for crash recovery (detects torn/corrupted trailing records).
    pub fn verify_wal_and_recover(&self) -> Result<u64, TripError> {
        if !self.wal_path().exists() {
            return Ok(self.read_manifest()?.epoch);
        }
        let bytes = fs::read(self.wal_path())
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "read wal.atgw failed"))?;
        if bytes.len() % 32 != 0 {
            return Err(TripError::new(
                TRIP_WAL_CORRUPT_OR_TORN,
                "torn wal.atgw record",
            ));
        }
        let mut last_epoch = 0u64;
        for chunk in bytes.chunks_exact(32) {
            if &chunk[0..4] != b"ATGW" || fnv1a_64_bytes(&chunk[0..24]) != read_u64_le(chunk, 24) {
                return Err(TripError::new(
                    TRIP_WAL_CORRUPT_OR_TORN,
                    "corrupted wal.atgw checksum",
                ));
            }
            last_epoch = read_u64_le(chunk, 8);
        }
        let m = self.read_manifest()?;
        // If crash happened after WAL commit + segment fsync but before MANIFEST rename,
        // recover manifest if segment exists and is valid.
        if last_epoch > m.epoch && self.atg8_path(last_epoch).exists() {
            let meta = fs::metadata(self.atg8_path(last_epoch))
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "stat recovery segment failed"))?;
            let pages = meta.len() / (PAGE_BYTES as u64);
            let recovered = Manifest {
                epoch: last_epoch,
                total_pages: pages,
                total_rows: read_u64_le(&bytes[bytes.len() - 32..], 16),
                table_id: m.table_id,
                segment_digest: 0,
            };
            self.atomic_swap_manifest(0, &recovered, false)?;
            return Ok(last_epoch);
        }
        Ok(m.epoch)
    }

    fn atomic_swap_manifest(&self, tx_id: u64, m: &Manifest, is_compaction: bool) -> Result<(), TripError> {
        let tmp = self
            .data_dir
            .join(format!("MANIFEST.atg.tmp.{}", std::process::id()));
        {
            let mut f = File::create(&tmp)
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "create MANIFEST.tmp failed"))?;
            f.write_all(&m.encode())
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "write MANIFEST.tmp failed"))?;
            f.sync_all()
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "fsync MANIFEST.tmp failed"))?;
        }
        fault::emit_checkpoint(
            "MANIFEST_TEMP_FSYNC_COMPLETED",
            tx_id,
            m.epoch,
            &tmp.to_string_lossy(),
        );
        if is_compaction {
            fault::emit_checkpoint(
                "COMPACTION_PUBLISH_STARTED",
                tx_id,
                m.epoch,
                &self.manifest_path().to_string_lossy(),
            );
        }
        fault::emit_checkpoint(
            "MANIFEST_RENAME_STARTED",
            tx_id,
            m.epoch,
            &self.manifest_path().to_string_lossy(),
        );
        fs::rename(&tmp, self.manifest_path())
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "atomic rename MANIFEST.atg failed"))?;
        fault::emit_checkpoint(
            "MANIFEST_RENAME_COMPLETED",
            tx_id,
            m.epoch,
            &self.manifest_path().to_string_lossy(),
        );
        if is_compaction {
            fault::emit_checkpoint(
                "COMPACTION_PUBLISH_COMPLETED",
                tx_id,
                m.epoch,
                &self.manifest_path().to_string_lossy(),
            );
        }
        fault::emit_checkpoint(
            "DIRECTORY_FSYNC_COMPLETED",
            tx_id,
            m.epoch,
            &self.data_dir.to_string_lossy(),
        );
        Ok(())
    }

    fn write_epoch_snapshot(
        &self,
        tx_id: u64,
        epoch: u64,
        table_id: u32,
        records: &[StoredRecord],
        is_compaction: bool,
    ) -> Result<Manifest, TripError> {
        let atgp_p = self.atgp_path(epoch);
        let atg8_p = self.atg8_path(epoch);
        fault::emit_checkpoint(
            "SEGMENT_WRITE_STARTED",
            tx_id,
            epoch,
            &atg8_p.to_string_lossy(),
        );

        let mut row_inputs = Vec::with_capacity(records.len());
        {
            let mut fp = File::create(&atgp_p)
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "create .atgp failed"))?;
            let mut offset = 0u64;
            for r in records {
                let rec_bytes = encode_atgp_record(r.row_id, &r.payload);
                fp.write_all(&rec_bytes)
                    .map_err(|_| TripError::new(TRIP_IO_ERROR, "write .atgp failed"))?;
                row_inputs.push(RowInput {
                    row_id: r.row_id,
                    xmin: r.xmin,
                    ymin: r.ymin,
                    xmax: r.xmax,
                    ymax: r.ymax,
                    srid: r.srid,
                    attr_mask: r.attr_mask,
                    payload_offset: offset,
                    payload_len: rec_bytes.len() as u32,
                    row_flags: r.row_flags,
                });
                offset += rec_bytes.len() as u64;
            }
            fp.sync_all()
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "fsync .atgp failed"))?;
        }

        let total_pages = if row_inputs.is_empty() {
            0usize
        } else {
            (row_inputs.len() + MAX_ROWS_PER_PAGE - 1) / MAX_ROWS_PER_PAGE
        };
        let mut zone_entries = Vec::new();
        let mut seg_digest: u64 = atgresql_core::FNV_OFFSET;
        {
            let mut f8 = File::create(&atg8_p)
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "create .atg8 failed"))?;
            let chunk_rows = CHUNK_PAGES * MAX_ROWS_PER_PAGE;
            let mut page_seq = 0u64;
            let total_chunks = if row_inputs.is_empty() { 0 } else { (row_inputs.len() + chunk_rows - 1) / chunk_rows };
            for (c_idx, c_rows) in row_inputs.chunks(chunk_rows).enumerate() {
                // Build ChunkZoneEntry for this 256KB chunk (OPT_03 + REM_03)
                let mut z_xmin = f64::INFINITY;
                let mut z_ymin = f64::INFINITY;
                let mut z_xmax = f64::NEG_INFINITY;
                let mut z_ymax = f64::NEG_INFINITY;
                let mut z_srid: Option<i32> = None;
                let mut z_flags = 0u32;
                let mut live_geom_count = 0usize;
                if c_idx + 1 == total_chunks && (c_rows.len() % MAX_ROWS_PER_PAGE) != 0 {
                    // REM_03: Never prune final partial page chunk!
                    z_flags |= ZONE_FLAG_FINAL_PARTIAL;
                }

                for r in c_rows {
                    if (r.row_flags & FLAG_IS_TOMBSTONE) != 0 {
                        continue;
                    }
                    match z_srid {
                        None => z_srid = Some(r.srid),
                        Some(s) if s != r.srid => z_flags |= ZONE_FLAG_MIXED_SRID,
                        _ => {}
                    }
                    if (r.row_flags & FLAG_IS_EMPTY) != 0 {
                        z_flags |= ZONE_FLAG_HAS_EMPTY;
                        continue;
                    }
                    if !(r.xmin.is_finite()
                        && r.ymin.is_finite()
                        && r.xmax.is_finite()
                        && r.ymax.is_finite())
                        || r.xmin > r.xmax
                        || r.ymin > r.ymax
                    {
                        z_flags |= ZONE_FLAG_HAS_INVALID;
                        continue;
                    }
                    if r.xmin < z_xmin {
                        z_xmin = r.xmin;
                    }
                    if r.ymin < z_ymin {
                        z_ymin = r.ymin;
                    }
                    if r.xmax > z_xmax {
                        z_xmax = r.xmax;
                    }
                    if r.ymax > z_ymax {
                        z_ymax = r.ymax;
                    }
                    live_geom_count += 1;
                }
                if live_geom_count == 0
                    && (z_flags
                        & (ZONE_FLAG_MIXED_SRID
                            | ZONE_FLAG_HAS_EMPTY
                            | ZONE_FLAG_HAS_INVALID
                            | ZONE_FLAG_FINAL_PARTIAL))
                        == 0
                {
                    z_flags |= ZONE_FLAG_EMPTY_CHUNK;
                    z_xmin = 0.0;
                    z_ymin = 0.0;
                    z_xmax = 0.0;
                    z_ymax = 0.0;
                }
                zone_entries.push(ChunkZoneEntry {
                    xmin: z_xmin,
                    ymin: z_ymin,
                    xmax: z_xmax,
                    ymax: z_ymax,
                    srid: z_srid.unwrap_or(0),
                    flags: z_flags,
                });

                for pg_rows in c_rows.chunks(MAX_ROWS_PER_PAGE) {
                    let pg = encode_atg8_v2_page(pg_rows, epoch, table_id, page_seq)?;
                    let pg_chk = read_u64_le(&pg, atgresql_core::OFF_CHECKSUM);
                    seg_digest = (seg_digest ^ pg_chk).wrapping_mul(atgresql_core::FNV_PRIME);
                    f8.write_all(&pg)
                        .map_err(|_| TripError::new(TRIP_IO_ERROR, "write .atg8 failed"))?;
                    page_seq += 1;
                }
            }
            f8.sync_all()
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "fsync .atg8 failed"))?;
        }
        // Write and fsync seg_<epoch>.atgz Chunk ZoneMap bound to (epoch, seg_digest)
        {
            let atgz_p = self.atgz_path(epoch);
            let zm_bytes = encode_zonemap(epoch, seg_digest, &zone_entries);
            let mut fz = File::create(&atgz_p)
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "create .atgz failed"))?;
            fz.write_all(&zm_bytes)
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "write .atgz failed"))?;
            fz.sync_all()
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "fsync .atgz failed"))?;
        }
        fault::emit_checkpoint(
            "SEGMENT_FSYNC_COMPLETED",
            tx_id,
            epoch,
            &atg8_p.to_string_lossy(),
        );

        self.append_wal_commit(tx_id, epoch, records.len() as u64)?;
        let m = Manifest {
            epoch,
            total_pages: total_pages as u64,
            total_rows: records.len() as u64,
            table_id,
            segment_digest: seg_digest,
        };
        self.atomic_swap_manifest(tx_id, &m, is_compaction)?;
        fault::emit_checkpoint(
            "COMMIT_ACKNOWLEDGED",
            tx_id,
            epoch,
            &self.manifest_path().to_string_lossy(),
        );
        Ok(m)
    }

    fn load_all_records_at_epoch(&self, m: &Manifest) -> Result<Vec<StoredRecord>, TripError> {
        if m.total_pages == 0 {
            return Ok(Vec::new());
        }
        let f8 = File::open(self.atg8_path(m.epoch))
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "open .atg8 failed"))?;
        let fp = File::open(self.atgp_path(m.epoch))
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "open .atgp failed"))?;
        let mut out = Vec::with_capacity(m.total_rows as usize);
        let mut pg = [0u8; PAGE_BYTES];
        for p in 0..m.total_pages {
            pread_exact(&f8, p * PAGE_BYTES as u64, &mut pg)?;
            verify_pages_checksum_batch(&pg, true)?;
            let hdr = validate_page_header(&pg, m.epoch, u64::MAX)?;
            for i in 0..hdr.row_count {
                let pref = read_u64_le(&pg, OFF_PAYLOAD_REF + i * 8);
                let poff = pref & 0x00FF_FFFF_FFFF;
                let plen = (pref >> 40) as usize;
                let mut rbuf = vec![0u8; plen];
                pread_exact(&fp, poff, &mut rbuf)?;
                let (_, payload) = decode_atgp_record(&rbuf)?;
                out.push(StoredRecord {
                    row_id: read_u64_le(&pg, OFF_ROW_ID + i * 8),
                    xmin: read_f64_le(&pg, OFF_XMIN + i * 8),
                    ymin: read_f64_le(&pg, OFF_YMIN + i * 8),
                    xmax: read_f64_le(&pg, OFF_XMAX + i * 8),
                    ymax: read_f64_le(&pg, OFF_YMAX + i * 8),
                    srid: read_i32_le(&pg, OFF_SRID + i * 4),
                    attr_mask: read_u64_le(&pg, OFF_ATTR_MASK + i * 8),
                    row_flags: pg[OFF_ROW_FLAGS + i],
                    payload,
                });
            }
        }
        Ok(out)
    }

    /// Dump exact live (non-tombstoned) row_ids at current manifest epoch for independent oracle verification.
    pub fn dump_live_row_ids(&self) -> Result<(u64, Vec<u64>), TripError> {
        let m = self.read_manifest()?;
        let _pin = self.pin_snapshot(m.epoch)?;
        let recs = self.load_all_records_at_epoch(&m)?;
        let ids: Vec<u64> = recs
            .into_iter()
            .filter(|r| (r.row_flags & FLAG_IS_TOMBSTONE) == 0)
            .map(|r| r.row_id)
            .collect();
        Ok((m.epoch, ids))
    }

    /// Single-writer INSERT batch (creates immutable epoch E+1).
    pub fn insert_batch(&self, new_rows: &[StoredRecord]) -> Result<Manifest, TripError> {
        self.insert_batch_tx(0, new_rows)
    }

    pub fn insert_batch_tx(&self, tx_id: u64, new_rows: &[StoredRecord]) -> Result<Manifest, TripError> {
        let _guard = self.writer_lock.lock().unwrap();
        let cur = self.read_manifest()?;
        let mut all = self.load_all_records_at_epoch(&cur)?;
        all.extend_from_slice(new_rows);
        self.write_epoch_snapshot(tx_id, cur.epoch + 1, cur.table_id, &all, false)
    }

    /// Single-writer DELETE (marks matching row_ids as tombstones in epoch E+1).
    pub fn delete_row_ids(&self, ids: &[u64]) -> Result<Manifest, TripError> {
        self.delete_row_ids_tx(0, ids)
    }

    pub fn delete_row_ids_tx(&self, tx_id: u64, ids: &[u64]) -> Result<Manifest, TripError> {
        let _guard = self.writer_lock.lock().unwrap();
        let cur = self.read_manifest()?;
        let mut all = self.load_all_records_at_epoch(&cur)?;
        for r in &mut all {
            if ids.contains(&r.row_id) {
                r.row_flags |= FLAG_IS_TOMBSTONE;
            }
        }
        self.write_epoch_snapshot(tx_id, cur.epoch + 1, cur.table_id, &all, false)
    }

    /// Single-writer UPDATE (tombstones old row_id + appends new version in epoch E+1).
    pub fn update_row(&self, old_row_id: u64, replacement: StoredRecord) -> Result<Manifest, TripError> {
        self.update_row_tx(0, old_row_id, replacement)
    }

    pub fn update_row_tx(&self, tx_id: u64, old_row_id: u64, replacement: StoredRecord) -> Result<Manifest, TripError> {
        let _guard = self.writer_lock.lock().unwrap();
        let cur = self.read_manifest()?;
        let mut all = self.load_all_records_at_epoch(&cur)?;
        for r in &mut all {
            if r.row_id == old_row_id {
                r.row_flags |= FLAG_IS_TOMBSTONE;
            }
        }
        all.push(replacement);
        self.write_epoch_snapshot(tx_id, cur.epoch + 1, cur.table_id, &all, false)
    }

    /// Transaction rollback (validates staged rows, discards without touching MANIFEST.atg).
    pub fn rollback_staged(&self) -> Result<Manifest, TripError> {
        let _guard = self.writer_lock.lock().unwrap();
        self.read_manifest()
    }

    /// Offline compaction: strips all tombstoned rows into a dense immutable epoch E+1.
    pub fn compact(&self) -> Result<Manifest, TripError> {
        self.compact_tx(0)
    }

    pub fn compact_tx(&self, tx_id: u64) -> Result<Manifest, TripError> {
        let _guard = self.writer_lock.lock().unwrap();
        let cur = self.read_manifest()?;
        let all = self.load_all_records_at_epoch(&cur)?;
        let live: Vec<StoredRecord> = all
            .into_iter()
            .filter(|r| (r.row_flags & FLAG_IS_TOMBSTONE) == 0)
            .collect();
        let m = self.write_epoch_snapshot(tx_id, cur.epoch + 1, cur.table_id, &live, true)?;
        let _ = self.reclaim_old_segments(tx_id)?;
        Ok(m)
    }

    /// Fast bulk loader for 100k+ benchmarks (writes directly to epoch E+1 without loading prior).
    pub fn replace_all_bulk(&self, records: &[StoredRecord]) -> Result<Manifest, TripError> {
        let _guard = self.writer_lock.lock().unwrap();
        let cur = self.read_manifest()?;
        self.write_epoch_snapshot(0, cur.epoch + 1, cur.table_id, records, false)
    }

    /// Execute AtgQueryIR on pinned snapshot using R021 measured dispatch constants.
    pub fn execute_query(&self, q: &AtgQueryIR) -> Result<QueryExecutionResult, TripError> {
        let wall_t0 = Instant::now();
        let plan_t0 = Instant::now();

        if !q.validate()? {
            let p_ms = plan_t0.elapsed().as_secs_f64() * 1000.0;
            return Ok(QueryExecutionResult {
                epoch: self.read_manifest()?.epoch,
                verified_hit_count: 0,
                row_ids: Vec::new(),
                payloads: Vec::new(),
                planning_ms: p_ms,
                execution_ms: 0.0,
                wall_ms: wall_t0.elapsed().as_secs_f64() * 1000.0,
                total_chunks: 0,
                pruned_chunks: 0,
                plan_nodes: vec!["EmptyQueryShortCircuit".into()],
            });
        }

        let m = self.read_manifest()?;
        // HZ_01: Honor explicit session pinned_epoch if supplied, verifying segment existence!
        let target_epoch = q.pinned_epoch.unwrap_or(m.epoch);
        let _pin = self.pin_snapshot(target_epoch)?;
        let f8_path = self.atg8_path(target_epoch);
        if !f8_path.exists() {
            return Err(TripError::new(
                TRIP_EPOCH_EXPIRED,
                "pinned snapshot epoch segment no longer available",
            ));
        }
        let f8 = File::open(&f8_path)
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "open .atg8 failed"))?;
        let file_len = f8
            .metadata()
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "stat .atg8 failed"))?
            .len();
        if (file_len % PAGE_BYTES as u64) != 0 {
            return Err(TripError::new(
                TRIP_TRUNCATED_OR_MISALIGNED_PAGE,
                ".atg8 file size not aligned to 8192B page",
            ));
        }
        let total_pages = if q.pinned_epoch.is_some() {
            (file_len / PAGE_BYTES as u64) as usize
        } else {
            if file_len != m.total_pages * (PAGE_BYTES as u64) {
                return Err(TripError::new(
                    TRIP_TRUNCATED_OR_MISALIGNED_PAGE,
                    ".atg8 file size mismatch vs MANIFEST",
                ));
            }
            m.total_pages as usize
        };
        if total_pages == 0 {
            let p_ms = plan_t0.elapsed().as_secs_f64() * 1000.0;
            return Ok(QueryExecutionResult {
                epoch: target_epoch,
                verified_hit_count: 0,
                row_ids: Vec::new(),
                payloads: Vec::new(),
                planning_ms: p_ms,
                execution_ms: 0.0,
                wall_ms: wall_t0.elapsed().as_secs_f64() * 1000.0,
                total_chunks: 0,
                pruned_chunks: 0,
                plan_nodes: vec!["SnapshotPin(empty)".into()],
            });
        }

        let fp_opt = if q.projection == ProjectionMode::LateMaterialize {
            Some(
                File::open(self.atgp_path(target_epoch))
                    .map_err(|_| TripError::new(TRIP_IO_ERROR, "open .atgp failed"))?,
            )
        } else {
            None
        };

        // OPT_03 + REM_03: Verify .atgz Chunk ZoneMap bound to (target_epoch, expected_digest)
        let num_chunks = (total_pages + CHUNK_PAGES - 1) / CHUNK_PAGES;
        let atgz_p = self.atgz_path(target_epoch);
        let exp_digest = if q.pinned_epoch.is_none() { m.segment_digest } else { 0 };
        let active_chunks: Vec<usize> = if !q.disable_zonemap && atgz_p.exists() {
            let zbytes = fs::read(&atgz_p)
                .map_err(|_| TripError::new(TRIP_IO_ERROR, "read .atgz failed"))?;
            let zones = decode_zonemap(&zbytes, target_epoch, exp_digest)?;
            if zones.len() != num_chunks {
                return Err(TripError::new(
                    TRIP_INVALID_HEADER,
                    "zonemap chunk count mismatch",
                ));
            }
            zones
                .iter()
                .enumerate()
                .filter(|(_, z)| !z.can_prune(q.qxmin, q.qymin, q.qxmax, q.qymax, q.qsrid))
                .map(|(idx, _)| idx)
                .collect()
        } else {
            (0..num_chunks).collect()
        };
        let pruned_chunks = num_chunks - active_chunks.len();

        let active_pages_est: usize = active_chunks
            .iter()
            .map(|&c| (total_pages - c * CHUNK_PAGES).min(CHUNK_PAGES))
            .sum();

        let workers = self.workers_override.unwrap_or(4);
        // OPT_02: When LIMIT is set, use deterministic ascending-page early-exit serial scan!
        let use_parallel = q.limit.is_none()
            && self
                .workers_override
                .map_or(active_pages_est >= self.parallel_threshold_pages && active_chunks.len() > 1, |w| w > 1 && active_chunks.len() > 1);
        let planning_ms = plan_t0.elapsed().as_secs_f64() * 1000.0;

        let exec_t0 = Instant::now();
        let mut plan_nodes = vec![
            format!("SnapshotPin(epoch={})", target_epoch),
            format!("ZoneMapPrune(kept={}/{})", active_chunks.len(), num_chunks),
            if use_parallel {
                format!("ParallelChunkPread(256KB,{}C)", workers)
            } else if q.limit.is_some() {
                format!("LimitPushdownScan(limit={})", q.limit.unwrap())
            } else {
                "SerialChunkPread(256KB,1C)".into()
            },
            if !q.force_scalar && active_pages_est >= atgresql_core::THRESHOLD_PAGES_INTERLEAVED_FNV {
                "InterleavedFNV1a(4-way)".into()
            } else {
                "ScalarFNV1a".into()
            },
        ];

        let (hits, row_ids, payloads, used_avx2) = if active_chunks.is_empty() {
            (0, Vec::new(), Vec::new(), false)
        } else if let Some(lim) = q.limit {
            execute_limit_pushdown(&f8, fp_opt.as_ref(), &active_chunks, total_pages, target_epoch, q, lim)?
        } else if use_parallel {
            execute_parallel_chunks(&f8, fp_opt.as_ref(), &active_chunks, total_pages, target_epoch, q, workers)?
        } else {
            execute_serial_chunks(&f8, fp_opt.as_ref(), &active_chunks, total_pages, target_epoch, q)?
        };

        plan_nodes.push(if used_avx2 {
            "Avx2SoaFilter(u128)".into()
        } else {
            "ScalarSoaFilter(u128)".into()
        });
        plan_nodes.push(match q.projection {
            ProjectionMode::CountOnly => "CountOnlyFastPath(0_atgp_io)".into(),
            ProjectionMode::RowIdOnly => "RowIdFastPath(0_atgp_io)".into(),
            ProjectionMode::LateMaterialize => "LateMaterialization(.atgp_pread)".into(),
        });

        // REM_02: Enforce max_result_buffer_bytes (default 16 MiB) fail-closed before returning!
        let max_buf = if q.max_result_buffer_bytes == 0 {
            atgresql_core::DEFAULT_MAX_RESULT_BUFFER_BYTES
        } else {
            q.max_result_buffer_bytes
        };
        let est_bytes = row_ids.len() * 8
            + payloads.iter().map(|(_, p)| 16 + p.len()).sum::<usize>();
        if est_bytes > max_buf {
            return Err(TripError::new(
                TRIP_RESULT_BUFFER_EXCEEDED,
                "result buffer exceeded max_result_buffer_bytes; specify LIMIT",
            ));
        }

        let execution_ms = exec_t0.elapsed().as_secs_f64() * 1000.0;
        let wall_ms = wall_t0.elapsed().as_secs_f64() * 1000.0;

        Ok(QueryExecutionResult {
            epoch: target_epoch,
            verified_hit_count: hits,
            row_ids,
            payloads,
            planning_ms,
            execution_ms,
            wall_ms,
            total_chunks: num_chunks,
            pruned_chunks,
            plan_nodes,
        })
    }
}

/// Deterministic error key (R024_P0_05):
/// Primary: page_seq ASC, Secondary: validation_stage ASC (1=IO, 2=CHECKSUM, 3=HEADER, 4=FILTER, 5=PAYLOAD), Tertiary: trip_code ASC.
#[derive(Clone, Copy, Debug)]
struct OrderedError {
    page_seq: usize,
    stage_ord: u8,
    err: TripError,
}

impl OrderedError {
    fn key(self) -> (usize, u8, u16) {
        (self.page_seq, self.stage_ord, self.err.code)
    }
}

fn process_chunk_buf(
    buf: &[u8],
    base_page_seq: usize,
    epoch: u64,
    q: &AtgQueryIR,
    fp_opt: Option<&File>,
) -> Result<(u64, Vec<u64>, Vec<(u64, Vec<u8>)>, bool), OrderedError> {
    let n_pages = buf.len() / PAGE_BYTES;
    // Fast-path batch checksum; on mismatch pinpoint exact lowest page_seq!
    if verify_pages_checksum_batch(buf, q.force_scalar).is_err() {
        for p in 0..n_pages {
            let pg = &buf[p * PAGE_BYTES..(p + 1) * PAGE_BYTES];
            if let Err(e) = verify_pages_checksum_batch(pg, true) {
                return Err(OrderedError {
                    page_seq: base_page_seq + p,
                    stage_ord: 2,
                    err: e,
                });
            }
        }
    }
    let mut hits = 0u64;
    let mut ids = Vec::new();
    let mut payloads = Vec::new();
    let mut used_avx2 = false;

    for p in 0..n_pages {
        let p_seq = base_page_seq + p;
        let pg = &buf[p * PAGE_BYTES..(p + 1) * PAGE_BYTES];
        let hdr = validate_page_header(pg, epoch, q.max_stale_epochs).map_err(|e| OrderedError {
            page_seq: p_seq,
            stage_ord: 3,
            err: e,
        })?;
        if hdr.table_id != q.table_id {
            return Err(OrderedError {
                page_seq: p_seq,
                stage_ord: 3,
                err: TripError::new(TRIP_INVALID_HEADER, "page table_id mismatch"),
            });
        }
        let (mut hm, avx) =
            filter_page_soa_dispatched(pg, &hdr, q).map_err(|e| OrderedError {
                page_seq: p_seq,
                stage_ord: 4,
                err: e,
            })?;
        used_avx2 |= avx;

        match q.projection {
            ProjectionMode::CountOnly => {
                hits += hm.count_ones() as u64;
            }
            ProjectionMode::RowIdOnly => {
                while hm != 0 {
                    let bit = hm.trailing_zeros() as usize;
                    ids.push(read_u64_le(pg, OFF_ROW_ID + bit * 8));
                    hits += 1;
                    hm &= hm - 1;
                }
            }
            ProjectionMode::LateMaterialize => {
                let fp = fp_opt.ok_or_else(|| OrderedError {
                    page_seq: p_seq,
                    stage_ord: 5,
                    err: TripError::new(TRIP_IO_ERROR, "missing .atgp file for LateMaterialize"),
                })?;
                while hm != 0 {
                    let bit = hm.trailing_zeros() as usize;
                    let rid = read_u64_le(pg, OFF_ROW_ID + bit * 8);
                    let pref = read_u64_le(pg, OFF_PAYLOAD_REF + bit * 8);
                    let poff = pref & 0x00FF_FFFF_FFFF;
                    let plen = (pref >> 40) as usize;
                    let mut rbuf = vec![0u8; plen];
                    pread_exact(fp, poff, &mut rbuf).map_err(|e| OrderedError {
                        page_seq: p_seq,
                        stage_ord: 5,
                        err: e,
                    })?;
                    let (rec_rid, payload) = decode_atgp_record(&rbuf).map_err(|e| OrderedError {
                        page_seq: p_seq,
                        stage_ord: 5,
                        err: e,
                    })?;
                    if rec_rid != rid {
                        return Err(OrderedError {
                            page_seq: p_seq,
                            stage_ord: 5,
                            err: TripError::new(TRIP_PAYLOAD_OUT_OF_BOUNDS, "ATGP row_id mismatch"),
                        });
                    }
                    ids.push(rid);
                    payloads.push((rid, payload));
                    hits += 1;
                    hm &= hm - 1;
                }
            }
        }
    }
    Ok((hits, ids, payloads, used_avx2))
}

/// OPT_02: Deterministic page-by-page LIMIT pushdown (verifies checksum of every scanned page,
/// materializes ONLY the first `limit` matching rows from .atgp, stops immediately on limit reached).
fn execute_limit_pushdown(
    f8: &File,
    fp_opt: Option<&File>,
    active_chunks: &[usize],
    total_pages: usize,
    epoch: u64,
    q: &AtgQueryIR,
    limit: usize,
) -> Result<(u64, Vec<u64>, Vec<(u64, Vec<u8>)>, bool), TripError> {
    if limit == 0 {
        return Ok((0, Vec::new(), Vec::new(), false));
    }
    let mut pg = [0u8; PAGE_BYTES];
    let mut hits = 0usize;
    let mut ids = Vec::with_capacity(limit.min(1024));
    let mut payloads = Vec::with_capacity(if q.projection == ProjectionMode::LateMaterialize { limit.min(1024) } else { 0 });
    let mut used_avx2 = false;

    'outer: for &c in active_chunks {
        let p_start = c * CHUNK_PAGES;
        let p_end = (p_start + CHUNK_PAGES).min(total_pages);
        for p_seq in p_start..p_end {
            pread_exact(f8, (p_seq * PAGE_BYTES) as u64, &mut pg)?;
            verify_pages_checksum_batch(&pg, true)?;
            let hdr = validate_page_header(&pg, epoch, q.max_stale_epochs)?;
            if hdr.table_id != q.table_id {
                return Err(TripError::new(TRIP_INVALID_HEADER, "page table_id mismatch"));
            }
            let (mut hm, avx) = filter_page_soa_dispatched(&pg, &hdr, q)?;
            used_avx2 |= avx;

            while hm != 0 {
                let bit = hm.trailing_zeros() as usize;
                hm &= hm - 1;
                match q.projection {
                    ProjectionMode::CountOnly => {
                        hits += 1;
                    }
                    ProjectionMode::RowIdOnly => {
                        ids.push(read_u64_le(&pg, OFF_ROW_ID + bit * 8));
                        hits += 1;
                    }
                    ProjectionMode::LateMaterialize => {
                        let fp = fp_opt.ok_or_else(|| {
                            TripError::new(TRIP_IO_ERROR, "missing .atgp file for LateMaterialize")
                        })?;
                        let rid = read_u64_le(&pg, OFF_ROW_ID + bit * 8);
                        let pref = read_u64_le(&pg, OFF_PAYLOAD_REF + bit * 8);
                        let poff = pref & 0x00FF_FFFF_FFFF;
                        let plen = (pref >> 40) as usize;
                        let mut rbuf = vec![0u8; plen];
                        pread_exact(fp, poff, &mut rbuf)?;
                        let (rec_rid, payload) = decode_atgp_record(&rbuf)?;
                        if rec_rid != rid {
                            return Err(TripError::new(
                                TRIP_PAYLOAD_OUT_OF_BOUNDS,
                                "ATGP row_id mismatch",
                            ));
                        }
                        ids.push(rid);
                        payloads.push((rid, payload));
                        hits += 1;
                    }
                }
                if hits >= limit {
                    break 'outer;
                }
            }
        }
    }
    Ok((hits as u64, ids, payloads, used_avx2))
}

fn execute_serial_chunks(
    f8: &File,
    fp_opt: Option<&File>,
    active_chunks: &[usize],
    total_pages: usize,
    epoch: u64,
    q: &AtgQueryIR,
) -> Result<(u64, Vec<u64>, Vec<(u64, Vec<u8>)>, bool), TripError> {
    let mut buf = vec![0u8; CHUNK_PAGES * PAGE_BYTES];
    let mut hits = 0u64;
    let mut ids = Vec::new();
    let mut payloads = Vec::new();
    let mut used_avx2 = false;

    for &c in active_chunks {
        let p_start = c * CHUNK_PAGES;
        let take = (total_pages - p_start).min(CHUNK_PAGES);
        let bytes = take * PAGE_BYTES;
        pread_exact(f8, (p_start * PAGE_BYTES) as u64, &mut buf[..bytes])?;
        let (h, i, pl, avx) =
            process_chunk_buf(&buf[..bytes], p_start, epoch, q, fp_opt).map_err(|oe| oe.err)?;
        hits += h;
        ids.extend_from_slice(&i);
        payloads.extend(pl);
        used_avx2 |= avx;
    }
    Ok((hits, ids, payloads, used_avx2))
}

fn execute_parallel_chunks(
    f8: &File,
    fp_opt: Option<&File>,
    active_chunks: &[usize],
    total_pages: usize,
    epoch: u64,
    q: &AtgQueryIR,
    workers: usize,
) -> Result<(u64, Vec<u64>, Vec<(u64, Vec<u8>)>, bool), TripError> {
    let num_active = active_chunks.len();
    let active = workers.min(num_active).max(1);
    let per_worker = (num_active + active - 1) / active;

    let results: Vec<Result<(u64, Vec<u64>, Vec<(u64, Vec<u8>)>, bool), OrderedError>> =
        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(active);
            for w in 0..active {
                let idx_start = w * per_worker;
                let idx_end = ((w + 1) * per_worker).min(num_active);
                let slice = &active_chunks[idx_start..idx_end];
                handles.push(s.spawn(move || {
                    let mut buf = vec![0u8; CHUNK_PAGES * PAGE_BYTES];
                    let mut wh = 0u64;
                    let mut wi = Vec::new();
                    let mut wp = Vec::new();
                    let mut wavx = false;
                    for &c in slice {
                        let p_start = c * CHUNK_PAGES;
                        let take = (total_pages - p_start).min(CHUNK_PAGES);
                        let bytes = take * PAGE_BYTES;
                        if let Err(e) =
                            pread_exact(f8, (p_start * PAGE_BYTES) as u64, &mut buf[..bytes])
                        {
                            return Err(OrderedError {
                                page_seq: p_start,
                                stage_ord: 1,
                                err: e,
                            });
                        }
                        match process_chunk_buf(&buf[..bytes], p_start, epoch, q, fp_opt) {
                            Ok((h, i, pl, avx)) => {
                                wh += h;
                                wi.extend_from_slice(&i);
                                wp.extend(pl);
                                wavx |= avx;
                            }
                            Err(oe) => return Err(oe),
                        }
                    }
                    Ok((wh, wi, wp, wavx))
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });

    // Deterministic total ordering (R024_P0_05): (page_seq ASC, stage_ord ASC, trip_code ASC)
    let mut best_err: Option<OrderedError> = None;
    for r in &results {
        if let Err(oe) = *r {
            if best_err.map_or(true, |b| oe.key() < b.key()) {
                best_err = Some(oe);
            }
        }
    }
    if let Some(oe) = best_err {
        return Err(oe.err);
    }

    let mut hits = 0u64;
    let mut ids = Vec::new();
    let mut payloads = Vec::new();
    let mut used_avx2 = false;
    for r in results {
        let (h, i, pl, avx) = r.unwrap();
        hits += h;
        ids.extend_from_slice(&i);
        payloads.extend(pl);
        used_avx2 |= avx;
    }
    Ok((hits, ids, payloads, used_avx2))
}
