//! Fault Checkpoint Instrumentation (R024_P0_02) — strictly opt-in via env vars.
//! When ATGRESQL_FAULT_RECEIPT_PATH is set, appends structured JSONL checkpoint arrival receipts.
//! When ATGRESQL_FAULT_CHECKPOINT matches `checkpoint`, flushes receipt and terminates with exit(99) (EXPECTED_KILL).

use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::process;

pub fn emit_checkpoint(checkpoint: &str, tx_id: u64, epoch: u64, target_file: &str) {
    let receipt_path = match env::var("ATGRESQL_FAULT_RECEIPT_PATH") {
        Ok(p) if !p.is_empty() => p,
        _ => return,
    };
    let target_cp = env::var("ATGRESQL_FAULT_CHECKPOINT").unwrap_or_default();
    let inject = target_cp == checkpoint;
    let pid = process::id();
    let esc_file = target_file.replace('\\', "/").replace('"', "'");

    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&receipt_path)
    {
        let _ = writeln!(
            f,
            "{{\"checkpoint\":\"{}\",\"pid\":{},\"tx_id\":{},\"epoch\":{},\"target_file\":\"{}\",\"injected_kill\":{}}}",
            checkpoint, pid, tx_id, epoch, esc_file, inject
        );
        let _ = f.flush();
    }

    if inject {
        // Controlled deterministic fault injection at proven checkpoint (exit 99 = EXPECTED_KILL)
        process::exit(99);
    }
}
