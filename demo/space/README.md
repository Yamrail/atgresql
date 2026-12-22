---
title: Zetaris Data Harness x AtgreSQL x Ingridge OS Demo
emoji: 🛡️
colorFrom: blue
colorTo: indigo
sdk: static
pinned: false
license: other
---

# Zetaris Data Harness × AtgreSQL × Ingridge OS — R030 Interactive Demo

**Governance:** `HOLD` | `HUMAN_REVIEW_REQUIRED` | `HUMAN_ONLY` | `allow_canonical_repo_mutation: false`  
**License Boundary:** AtgreSQL Standalone = `PostgreSQL License (SPDX: PostgreSQL)` | Ingridge OS Integration Layer = `Apache-2.0` | GPL/PostGIS Runtime Links = `0` (`ldd = 4`)

---

## 1. Overview (English — Primary)

This self-contained Hugging Face Spaces Static SDK demo (`index.html`, zero external CDN dependencies) illustrates the integration architecture between:

1. **Zetaris Data Harness** (outer federated data virtualization layer connecting via standard PostgreSQL Wire Protocol v3),
2. **AtgreSQL Standalone (Mode B)** (pure Rust, zero-`mmap`, zero-external-crate deterministic spatial RDB with `verify_checksum=true`, `TCP_NODELAY`, `.atgz` ZoneMap, and OS kernel `flock`/`LockFileEx` snapshot pinning), and
3. **Ingridge OS (`yr-gates`)** (Fail-Closed governance gate enforcing `All-or-Nothing` 16 MiB bounded output atomicity and exit codes `{0, 10, 11, 12, 13}`).

### R029 Adversarial Falsification Compliance (F1–F7)
All benchmark figures in this demo strictly follow `R029_CORRECTED_CLAIMS_TABLE.yaml`:
- **F2 (`wall_ms` Default):** Default charts display apples-to-apples `wall_ms` (`planning_ms + execution_ms`):
  - **12M W1 (Morton Z-order vs unclustered PG19):** Mode A `52.19 ms` (`17.27x`) / Mode B TCP `49.63 ms` (`18.16x`) vs PG19 `901.13 ms`.
  - **12M W2 (Morton Z-order vs unclustered PG19 GiST):** Mode A `16.75 ms` (`0.98x`, parity with PG19 GiST `16.44 ms`) / Mode B TCP `19.74 ms` (`0.83x`). Scan-only `execution_ms` (`1.04 ms`, `15.70x`) is relegated to an auxiliary toggle with explicit `~15.7 ms planning_ms` disclosure.
  - **12M W3 (`LIMIT 100`):** R025→R026 speedup is `111.4x` on `wall_ms` (`1,618.24 ms -> 14.53 ms`) and `13,068x` on `execution_ms` (`1,596.92 ms -> 0.1222 ms`); upstream PG19 remains faster (`0.131 ms` wall / `0.042 ms` exec).
- **F1 (`GRID_UNSORTED` Toggle):** Apples-to-apples unsorted comparison included (`12M W1`: `6.02x` wall / `7.48x` exec; `12M W2`: `0.10x` wall / `0.12x` exec).
- **F5 (R028 10K Separation):** R028 warm persistent session latencies (`Mode A p50=0.3138 ms`, `Mode B p50=1.0482 ms`) are explicitly isolated and labeled `10,000 rows · Windows Native · Morton Z-order · n=500`.
- **F3 / F4 / F6 / F7:** PG19 configuration (`shared_buffers=256MB`, `max_parallel_workers_per_gather=2`), ZoneMap checksum scope, `CountOnly` working set (`773 MB` vs `2,274 MB`), warm-cache W4 caveat, and W3 count-only parity are disclosed verbatim inside the demo.

---

## 2. 日本語要約（Secondary — 副次要約）

本デモ（`index.html` 単一ファイル・外部 CDN 0 依存・Hugging Face Spaces Static SDK 互換）は、外側のデータ仮想化層 **Zetaris Data Harness** と内側の純 Rust 決定論的 RDB **AtgreSQL（Mode B: PG Wire Protocol v3）** および **Ingridge OS（yr-gates）** の Fail-Closed 連携構造を可視化します。

- すべてのベンチマーク数値・注記は **R029 敵対的反証（F1〜F7）** を完全反映しており、`wall_ms`（`planning + execution`）をデフォルト比較軸とし、`MORTON_ZORDER` / `GRID_UNSORTED` 切替、R028（`10,000` 行・Windows ネイティブ）の明確分離、および PG19 設定・検証範囲の開示を組み込んでいます。
- Mode B 実機バイナリ（`atgresql.exe`）に対する PG Wire v3 スモークテスト（`SELECT COUNT(*)`, `LIMIT 100`, 未対応 `JOIN -> SQLSTATE 0A000`, `16 MiB` 上限超過 `-> SQLSTATE 53200`）は全件 PASS しています。
