# AtgreSQL R023 / R024 — Scale (1M & 12M) & Destructive IV&V Report

**Date:** `2026-12-22` | **Verdict:** `HOLD` | **Final Judgment:** `HUMAN_REVIEW_REQUIRED` | **Human Gate:** `HUMAN_ONLY`  
**Binary:** `atgresql-standalone/target/release/atgresql.exe` (`SHA256=a2b0cf6c5fe7d95943fc9cb8c59aff1ce9131fe86a195e1204aa34cd07967a9f`)  
**Scope:** Isolated sandbox only (`0` canonical repo mutations; `process_kill_pass_implies_power_loss_safety: false`).

## 1. Executive Summary (English — Primary)

- **G_DEST_00..07:** All 8 technical gates **PASS** in isolated sandbox; **G_DEST_08** remains **`HUMAN_REVIEW_REQUIRED` (`HUMAN_ONLY`)**.
- **Fault Injection (`SUITE_D` — 14/14 Checkpoints):** Every mandatory checkpoint (`WAL_APPEND_STARTED` through `OLD_SEGMENT_RECLAIM_STARTED`) recorded arrival to `R024_FAULT_CHECKPOINT_RECEIPTS.jsonl`, triggered deterministic `EXPECTED_KILL` (`exit 99`), passed idempotent double-recovery, and matched `R024_INDEPENDENT_TRANSACTION_LEDGER.jsonl` with `0` acknowledged commit loss, `0` partial exposure, and `0` duplicate replay.
- **Snapshot Pin & GC (`R024_P0_04`):** Active cross-process pin prevented premature reclamation during compaction; unpinned old segments were reclaimed cleanly afterward (`0` leaked pins).
- **Parallel Error Ordering (`SUITE_E` / `R024_P0_05`):** Dual-fault (`page 35` SRID mismatch `101` + `page 127` checksum corruption `105`) deterministically reported `TRIP 101` across `(1, 2, 4, 8)` workers.
- **Scale E2E (`1M` & `12M` Synthetic Grid — Exact Independent Oracle Parity):**
  - **1M rows (`7,813` pages, `64.00 MB` / `61.04 MiB` ATG8):** `267,036` exact hits | Mode A SIMD+4C **`p50 = 31.0504 ms`** (`2.0613 GB/s`) vs Forced Scalar `36.381 ms` | Mode B PG Wire v3 **`p50 = 116.19 ms`** under 6 concurrent adversarial fuzz clients (`6/6` healthy clients unaffected).
  - **12M rows (`12,078,505` rows, `94,364` pages, `773.03 MB` / `737.22 MiB` ATG8):** **`3,225,321`** exact hits | Mode A SIMD+4C **`p50 = 335.9966 ms`** (`2.3007 GB/s`) vs Forced Scalar `456.9979 ms` | Mode B PG Wire v3 **`361.6573 ms`**.

## 2. 日本語要約（Secondary — 副次要約）

R024 の全 8 件の P0 指摘を隔離サンドボックス内の `atgresql-standalone` へ実装したうえで、`SUITE_D`（14/14 必須チェックポイント実 Kill＋独立取引台帳照合＋スナップショットピン/GC 競合検証）、`SUITE_E`（`1/2/4/8` ワーカー並列エラー決定論性）、`SUITE_F`（改ざん Fail-Closed）、1M 行および **12,078,505 行（94,364 頁、773.03 MB / 737.22 MiB ATG8）** の Mode A/B 実機計測、ならびに 6 並列ファズ攻撃下のプロトコル隔離を完遂しました。電源断耐性は未主張（プロセス Kill 復旧のみ検証済み）とし、最終判定は `HOLD` / `HUMAN_REVIEW_REQUIRED` / `HUMAN_ONLY` を維持します。
