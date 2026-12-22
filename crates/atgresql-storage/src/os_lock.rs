//! OS Kernel-Managed Shared/Exclusive File Lock for Snapshot Pinning & Safe GC (REM_01).
//! - Linux/Unix: flock(fd, LOCK_SH) for readers; flock(fd, LOCK_EX | LOCK_NB) for GC.
//! - Windows: LockFileEx(SHARED) for readers; LockFileEx(EXCLUSIVE | FAIL_IMMEDIATELY) for GC.
//! - Zero external crates; OS kernel automatically releases locks on SIGKILL / TerminateProcess.

use std::fs::{File, OpenOptions};
use std::path::Path;

use atgresql_core::{TripError, TRIP_IO_ERROR};

#[cfg(unix)]
mod imp {
    use std::fs::File;
    use std::os::unix::io::AsRawFd;

    const LOCK_SH: i32 = 1;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    const LOCK_UN: i32 = 8;

    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    pub fn lock_shared(f: &File) -> bool {
        unsafe { flock(f.as_raw_fd(), LOCK_SH) == 0 }
    }

    pub fn try_lock_exclusive(f: &File) -> bool {
        unsafe { flock(f.as_raw_fd(), LOCK_EX | LOCK_NB) == 0 }
    }

    pub fn unlock(f: &File) {
        unsafe {
            let _ = flock(f.as_raw_fd(), LOCK_UN);
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: isize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            h_file: isize,
            dw_flags: u32,
            dw_reserved: u32,
            n_bytes_low: u32,
            n_bytes_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn UnlockFileEx(
            h_file: isize,
            dw_reserved: u32,
            n_bytes_low: u32,
            n_bytes_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
    }

    fn zero_ov() -> Overlapped {
        Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: 0,
        }
    }

    pub fn lock_shared(f: &File) -> bool {
        let mut ov = zero_ov();
        unsafe { LockFileEx(f.as_raw_handle() as isize, 0, 0, 1, 0, &mut ov) != 0 }
    }

    pub fn try_lock_exclusive(f: &File) -> bool {
        let mut ov = zero_ov();
        unsafe {
            LockFileEx(
                f.as_raw_handle() as isize,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut ov,
            ) != 0
        }
    }

    pub fn unlock(f: &File) {
        let mut ov = zero_ov();
        unsafe {
            let _ = UnlockFileEx(f.as_raw_handle() as isize, 0, 1, 0, &mut ov);
        }
    }
}

/// RAII Shared Snapshot Lock Guard (held by readers on `seg_<epoch>.pin`).
pub struct SharedPinLock {
    file: File,
}

impl SharedPinLock {
    pub fn acquire(pin_path: &Path) -> Result<Self, TripError> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(pin_path)
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "open seg_<epoch>.pin failed"))?;
        if !imp::lock_shared(&file) {
            return Err(TripError::new(TRIP_IO_ERROR, "acquire LOCK_SH on pin failed"));
        }
        Ok(Self { file })
    }
}

impl Drop for SharedPinLock {
    fn drop(&mut self) {
        imp::unlock(&self.file);
    }
}

/// Non-blocking Exclusive GC Lock Guard (acquired by GC on `seg_<epoch>.pin`).
/// Returns `Ok(None)` if ANY live reader holds `LOCK_SH` -> GC MUST NOT reclaim!
pub struct ExclusiveGcLock {
    file: File,
}

impl ExclusiveGcLock {
    pub fn try_acquire(pin_path: &Path) -> Result<Option<Self>, TripError> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(pin_path)
            .map_err(|_| TripError::new(TRIP_IO_ERROR, "open seg_<epoch>.pin for GC failed"))?;
        if imp::try_lock_exclusive(&file) {
            Ok(Some(Self { file }))
        } else {
            Ok(None)
        }
    }
}

impl Drop for ExclusiveGcLock {
    fn drop(&mut self) {
        imp::unlock(&self.file);
    }
}
