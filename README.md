# AtgreSQL — Pure-Rust Deterministic Fail-Closed Spatial RDB (`v0.1.0`)

**Canonical Source of Truth:** [Yamrail/atgresql (`v0.1.0`)](https://github.com/Yamrail/atgresql)  
**Governance OS (Ingridge OS):** [Yamrail/ingridge-gen-os](https://github.com/Yamrail/ingridge-gen-os)  
**Hugging Face Dataset Mirror (Read-Only):** [YamRail/atgresql-evidence-bench](https://huggingface.co/datasets/YamRail/atgresql-evidence-bench)  
**Hugging Face Interactive Space:** [YamRail/atgresql-zetaris-demo](https://huggingface.co/spaces/YamRail/atgresql-zetaris-demo)  
**Governance:** `HOLD` | `HUMAN_REVIEW_REQUIRED` | `HUMAN_ONLY`  
**Licenses:** Engine (`crates/`) = **PostgreSQL License (`SPDX: PostgreSQL`)** | Integration, Demo & Evidence (`integration/`, `demo/`, `evidence/`) = **Apache-2.0** | GPL/PostGIS runtime links = **`0`** (Linux `ldd = 4` system libs)

---

## 1. Overview (English — Primary)

**AtgreSQL** is a standalone, pure-Rust spatial relational storage and query engine designed as the deterministic, Fail-Closed data substrate for **Ingridge OS** (`yr-gates`) and federated outer layers such as **Zetaris Data Harness** (via PostgreSQL Wire Protocol v3).

### Core Engineering Invariants
- **Zero External Cargo Crates (`crates/`):** `atgresql-core` (`#![no_std]`, `#![forbid(unsafe_code)]`), `atgresql-storage`, `atgresql-wire`, and `atgresql-cli` compile with `0` third-party crates and `-D warnings`.
- **Zero `mmap`:** Strict `pread` (Linux/Unix) and `seek_read` (Windows) + `fsync` + atomic `MANIFEST.atg` rename (`SIGBUS` eliminated).
- **Mandatory Integrity (`verify_checksum=true`):** Every query verifies `.atgz` whole-file FNV-1a + `(epoch, segment_digest)` binding against `MANIFEST.atg` + per-page FNV-1a on all non-pruned chunks.
- **OS Kernel Snapshot Pinning (`REM_01`):** Linux `flock(LOCK_SH / LOCK_EX|LOCK_NB)` and Windows `LockFileEx` guarantee live readers are never reclaimed (`0` dangling refs across `1,000`-iteration read/GC race) and crash/SIGKILL locks release immediately.
- **Bounded All-or-Nothing Output (`REM_02`):** `16 MiB` default result buffer cap fails closed (`Mode A: exit 11 / TRIP 212`, `Mode B: PG SQLSTATE 53200`) with `0` partial rows exposed on late-page corruption.
- **Dual Mode:** Mode A (Strict NDJSON IPC for edge/local LLMs, exit codes `{0, 10, 11, 12, 13}`) and Mode B (PostgreSQL Wire Protocol v3 TCP with `TCP_NODELAY` for Zetaris / `psql` / `psycopg`).

### R029 Adversarial-Falsified Benchmarks (WSL2 Linux, Intel Core i5-8250U)
All headline numbers below use **apples-to-apples `wall_ms` (`planning_ms + execution_ms`)** as the primary metric per `evidence/r029_adversarial_falsification/R029_CORRECTED_CLAIMS_TABLE.yaml`:

| Scale & Workload (WSL2 Linux, Warm OS Page Cache) | Layout | PG19 + PostGIS 3.7 (`wall_ms`) | AtgreSQL Mode A (`wall_ms`) | AtgreSQL Mode B TCP (`wall_ms`) | Speedup vs PG19 (`wall_ms`) | Auxiliary `execution_ms` Only (Excludes `planning_ms`) |
|---|---|---:|---:|---:|---:|---|
| **12M W1** Mid-Sel (~26.7%, `3,225,321` hits) | `MORTON_ZORDER` (PG unclustered) | `901.13 ms` | **`52.19 ms`** | **`49.63 ms`** | **`17.27x` (A) / `18.16x` (B)** | `34.68 ms` vs `900.99 ms` (`25.98x`) |
| **12M W1** Mid-Sel (~26.7%, `3,225,321` hits) | `GRID_UNSORTED` (identical layout) | `901.13 ms` | **`149.67 ms`** | **`146.55 ms`** | **`6.02x` (A) / `6.15x` (B)** | `120.42 ms` vs `900.99 ms` (`7.48x`) |
| **12M W2** High-Sel (~0.25%, `30,333` hits) | `MORTON_ZORDER` (PG unclustered) | `16.44 ms` | `16.75 ms` | `19.74 ms` | **`0.98x` (A, parity) / `0.83x` (B)** | `1.04 ms` vs `16.33 ms` (`15.70x`; excludes `~15.7 ms` `planning_ms`) |
| **12M W2** High-Sel (~0.25%, `30,333` hits) | `GRID_UNSORTED` (identical layout) | `16.44 ms` | `160.95 ms` | `161.77 ms` | **`0.10x` (slower than PG GiST)** | `130.99 ms` vs `16.33 ms` (`0.12x`) |
| **12M W3** `LIMIT 100` Late Mat. | `MORTON_ZORDER` | **`0.131 ms`** | `14.53 ms` | `19.82 ms` | PG19 faster (R025→R026: `111.4x` wall) | `0.1222 ms` vs `0.042 ms` (R025→R026: `13,068x` exec) |
| **12M Ingest + Index Build** | `--zorder + .atgz` vs `COPY + GiST` | `115.16 s` | **`31.19 s`** | — | **`3.69x` faster build** | Total disk: **`1,461 MB`** vs `2,274 MB` (`-35.7%`) |

#### Separate Reference — R028 Persistent Warm Session Latency (`10,000` rows, Windows Native, `n=500`) [F5]
> Strictly separated from 12M WSL2 results above (`10K` rows is `1/1,208th` of `12M`, Windows native, `MORTON_ZORDER`, warm persistent session):
> - **Mode A (NDJSON IPC, `n=500`):** `p50 = 0.3138 ms`, `p95 = 0.4550 ms`, `p99 = 0.5851 ms`, `IQR = 0.0290 ms`
> - **Mode B (PG Wire v3 `TCP_NODELAY`, `n=500`):** `p50 = 1.0482 ms`, `p95 = 1.3931 ms`, `p99 = 1.7090 ms`, `IQR = 0.1013 ms`

### Mandatory R029 Adversarial Disclosures (F1–F7)
- **F1 (Layout Asymmetry):** `MORTON_ZORDER` compares spatially sorted AtgreSQL against unclustered PG19 GiST. Unsorted apples-to-apples (`GRID_UNSORTED`) results are reported alongside every row.
- **F2 (Wall vs Execution):** Default headline comparisons use `wall_ms` (`planning_ms + execution_ms`). `12M W2` `1.04 ms` (`15.70x`) is scan `execution_ms` only and excludes `~15.7 ms` `planning_ms`.
- **F3 (PG19 Configuration):** PG19 + PostGIS 3.7 ran with `shared_buffers=256MB` and `max_parallel_workers_per_gather=2` (AtgreSQL used 4 threads). PG19 chose `Parallel Seq Scan` on `1M/12M W1` and `Bitmap Heap Scan` on `12M W2`.
- **F4 (ZoneMap Checksum Scope):** `verify_checksum=true` verifies whole `.atgz` FNV-1a + `(epoch, segment_digest)` binding + per-page FNV-1a on all non-pruned scanned chunks (`16/2,949 = 0.54%` on `12M W2`; `789/2,949 = 26.75%` on `12M W1`).
- **F5 (R028 10K Scale):** `0.3138 ms` / `1.0482 ms` are `10,000`-row Windows native warm-session measurements.
- **F6 (Footprint & Cache):** `CountOnly` reads `.atg8` (`773 MB`) vs PG `2,274 MB`. `W4` measures cold session startup over warm OS page cache (`drop_caches` not invoked; true cold-disk 12M latency is `UNKNOWN`).
- **F7 (Parity Scope):** `W1/W2` `COUNT(*)` matches PG19 + PostGIS 3.7 `100%` across all scales/layouts. `W3 (LIMIT 100)` verified exact row count (`== 100`) without `ORDER BY`.

### Full Evidence Archive Included (`evidence/`)
Every raw sample array (`9,400+` measurements), 14-checkpoint destructive kill ledger, 1:1 state-space receipt, 7-axis adversarial falsification report, and SHA-256 manifest is included in `evidence/` and sealed in `MASTER_SHA256SUMS.txt`.

---

## 2. 概要（Japanese — Secondary / 日本語副次）

**AtgreSQL** は、**Ingridge OS（`yr-gates`）** の決定論的・Fail-Closed データ基盤および **Zetaris Data Harness** 等の外部データ仮想化層（PostgreSQL Wire Protocol v3 接続）向けに設計された純 Rust スタンドアロン空間 RDB です。

- **クリーンルーム保証**: 外部 Cargo クレート `0`、`mmap` 全面禁止（`pread`/`seek_read` のみ）、PG/PostGIS/GEOS/PROJ リンク `0`（Linux `ldd = 4` 本）。エンジン単体は **PostgreSQL License**、Ingridge OS 統合層・デモ・証跡は **Apache-2.0** で厳格分離しています。
- **R029 敵対的反証（F1〜F7）完全開示**: 上記比較表はすべて `planning + execution` の **`wall_ms` 同士** を主指標とし、`MORTON_ZORDER` と `GRID_UNSORTED` の両条件、PG19 設定（`shared_buffers=256MB`, `max_parallel_workers_per_gather=2`）、ZoneMap 検証範囲、および R028 `10,000` 行 Windows 実測値の分離表記を明示しています。
- **全生証跡同梱**: `evidence/` 配下に `9,400+` 件の実測生標本、14 チェックポイント強制 Kill 台帳、状態空間 1:1 レシート、7 軸敵対的反証レポートを欠落 `0` 件で収録し、`MASTER_SHA256SUMS.txt` で封印しています。


---

## Respect, Scope and Attribution

This dataset holds deep respect for the **PostgreSQL Global Development Group** and the **PostGIS** maintainers, whose relational and spatial database engineering defines the upstream baseline (`PostgreSQL 19` + `PostGIS 3.7`) and PG Wire Protocol v3 ecosystem. YamRail's original work is scoped to a clean-room, pure-Rust standalone RDB (`AtgreSQL`, `PostgreSQL License`) and its falsifiable benchmark/evidence suite (`Apache-2.0`; see `LICENSE-POSTGRESQL`, `LICENSE-APACHE`, and `NOTICE`). This repository does not seek to replace general-purpose PostgreSQL/PostGIS, implies no upstream endorsement or affiliation, and publishes raw samples alongside self-discovered lose conditions (`R029 F1–F7`) where upstream PostgreSQL/PostGIS remains faster.

### 敬意・適用範囲・帰属について

本データセットは、上流の基準（`PostgreSQL 19` + `PostGIS 3.7`）および PG Wire Protocol v3 エコシステムを築いた **PostgreSQL Global Development Group** ならびに **PostGIS** メンテナーの皆様への深い敬意を前提としています。YamRail の独自範囲は、クリーンルーム純 Rust スタンドアロン RDB（`AtgreSQL`、`PostgreSQL License`）および反証可能なベンチマーク証跡群（`Apache-2.0`、`LICENSE-POSTGRESQL`・`LICENSE-APACHE`・`NOTICE` 参照）に限定されます。本リポジトリは汎用 PostgreSQL / PostGIS の置換や上流からの公式承認・提携を意味せず、上流 PostgreSQL / PostGIS の方が高速な条件を含む不利な実測事実（`R029 F1–F7`）も生標本とともに全面開示しています。

- **Authoritative License & Attribution Files:** [`LICENSE-POSTGRESQL`](./LICENSE-POSTGRESQL), [`LICENSE-APACHE`](./LICENSE-APACHE), and [`NOTICE`](./NOTICE).
