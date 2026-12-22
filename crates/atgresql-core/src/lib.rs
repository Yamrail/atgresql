#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod page;
pub mod query;
pub mod spatial;
pub mod trip;
pub mod zonemap;

pub use page::*;
pub use query::*;
pub use spatial::*;
pub use trip::*;
pub use zonemap::*;

/// R021 Intel Core i5-8250U measured dispatch constants.
pub const THRESHOLD_PAGES_INTERLEAVED_FNV: usize = 4; // >= 32 KB
pub const THRESHOLD_PAGES_SIMD: usize = 1; // >= 8 KB
pub const THRESHOLD_PAGES_PARALLEL: usize = 256; // >= 2 MB (conservative option: 512 / 4 MB)
pub const THRESHOLD_PAGES_PARALLEL_CONSERVATIVE: usize = 512; // >= 4 MB
