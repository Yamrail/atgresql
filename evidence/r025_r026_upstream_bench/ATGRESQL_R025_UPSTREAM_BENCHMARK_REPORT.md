# AtgreSQL R025 — Head-to-Head Benchmark vs. Upstream PostgreSQL 19 + PostGIS 3.7

**Task ID:** `ATGRESQL_R025_UPSTREAM_PG19_POSTGIS37_BENCHMARK` (`2026-12-22`)  
**Governance:** `verdict: HOLD` | `human_gate: HUMAN_ONLY` | `canonical_repo_mutated: false`  
**Environment (Identical Kernel & Storage):** `Linux JUNK02 6.18.58.1-microsoft-standard-WSL2 #1 SMP PREEMPT_DYNAMIC Tue Oct 27 00:24:11 UTC 2026 x86_64 x86_64 x86_64 GNU/Linux` (`4` vCPUs on Intel Core i5-8250U, ext4 `/tmp`)  
**Upstream Baseline:** PostgreSQL `19.0` + PostGIS `3.7 USE_GEOS=1 USE_PROJ=1 USE_STATS=1` (`shared_buffers=256MB`, `work_mem=64MB`, `max_parallel_workers_per_gather=2`, `jit=off`)  
**AtgreSQL Candidate:** Linux `--release` binary (`649,256` bytes, `4` `ldd` shared libs, `0` PG/PostGIS/GEOS/PROJ deps, `verify_checksum=true`, `mmap=0`)  
**Acceptance Gates:** `G_BENCH_01_EXACT_PARITY: PASS (0 mismatches)` | `G_BENCH_02_FAIR_ENVIRONMENT: PASS` | `G_BENCH_03_HF_SCHEMA_CLEAN: PASS (42 uniform flat JSONL rows)`

---

## 1. Executive Summary (English — Primary)

On identical WSL2 Linux kernel and ext4 storage with **`verify_checksum=true`** enforced on every AtgreSQL query (`mmap=0`) and **`0` hit-count discrepancies** against PostGIS 3.7 across `100K`, `1M`, and `12,078,505` rows:

1. **Mid-Selectivity Spatial Count (`W1`, ~26.7% selectivity) — AtgreSQL Wins Decisively (`4.2×` to `8.3×`):**
   - **100K (`26,796` hits):** AtgreSQL Mode A **`1.64 ms`** vs PG19 SeqScan `13.64 ms` (**`8.32×`**) and PG19 GiST `6.91 ms` (**`4.21×`**).
   - **1M (`267,036` hits):** AtgreSQL Mode A **`13.22 ms`** vs PG19 SeqScan `69.15 ms` (**`5.23×`**) and PG19 GiST `77.39 ms` (**`5.85×`**).
   - **12M (`3,225,321` hits):** AtgreSQL Mode A **`126.28 ms`** vs PG19 SeqScan `875.05 ms` (**`6.93×`**) and PG19 GiST `900.99 ms` (**`7.13×`**). Mode B PG Wire TCP (`196.06 ms`) is **`4.59×` faster** than PG19 GiST.
2. **Cold Session First Query (`W4`) & Build / Disk Footprint — AtgreSQL Wins:**
   - **Cold First Query (12M):** AtgreSQL **`186.66 ms`** vs PG19 `psql` `1,077.43 ms` (**`5.77×` faster**).
   - **12M Ingest/Index Build:** AtgreSQL **`31.19 s`** vs PG19 Load+GiST **`115.16 s`** (**`3.69×` faster**).
   - **12M Disk Footprint:** AtgreSQL **`1,461.50 MB`** total (`773.03 MB` ATG8) vs PG19+GiST **`2,274.46 MB`** (**`35.7%` smaller**).
3. **Honest Tradeoffs Where Upstream PG19 + GiST Wins (Disclosed for R026 Roadmap):**
   - **High-Selectivity Narrow BBox (`W2`, ~0.25% selectivity, `[10,10,15,15]`):** Because AtgreSQL v0.2.0 scans all verified pages linearly without a spatial index, **PG19 GiST beats AtgreSQL by `8.6×–10.5×`** (`0.17 ms` vs `1.78 ms` at 100K; `1.35 ms` vs `13.36 ms` at 1M; `16.33 ms` vs `140.67 ms` at 12M), while AtgreSQL still beats PG19 SeqScan by `4.6×–8.8×`. *(R026 fix: add lightweight per-256KB-chunk BBox zone-map pruning.)*
   - **`LIMIT 100` Row Fetch (`W3`):** PG19 short-circuits after ~370 rows (`0.04 ms`), whereas AtgreSQL v0.2.0 validates 100% of pages and materializes all matches before truncating to `LIMIT 100` (`16.21 ms` / `129.85 ms` / `1,596.92 ms`). *(R026 fix: push `LIMIT` down into deterministic chunk scan.)*
   - **Mode B TCP Latency Floor (~40 ms on small queries):** Caused by default TCP Nagle / delayed-ACK on `TcpStream`; fixable with `stream.set_nodelay(true)` in R026.

---

## 2. Full Measured Comparison Table (`p50` ms, WSL2 Linux)

| Scale (Rows) | Workload | Exact Hits | PG19 SeqScan (ms) | PG19 GiST (ms) | AtgreSQL Mode A (ms) | AtgreSQL Mode B (ms) | Mode A vs PG Seq | Mode A vs PG GiST |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| `100K` | `W1` Mid-Sel Count | `26,796` | `13.64` | `6.91` | **`1.64`** | `52.20` | **`8.32×`** | **`4.21×`** |
| `100K` | `W2` High-Sel Count | `252` | `15.74` | **`0.17`** | `1.78` | `55.92` | `8.84×` | `0.10×` (GiST wins) |
| `100K` | `W3` LIMIT 100 | `100` | **`0.04`** | `0.05` | `16.21` | `71.72` | `0.002×` (PG short-circuit) | `0.003×` |
| `100K` | `W4` Cold First Query | `26,796` | — | `27.72` | **`14.43`** | — | — | **`1.92×`** |
| `1M` | `W1` Mid-Sel Count | `267,036` | `69.15` | `77.39` | **`13.22`** | `76.11` | **`5.23×`** | **`5.85×`** |
| `1M` | `W2` High-Sel Count | `2,511` | `61.66` | **`1.35`** | `13.36` | `68.11` | `4.62×` | `0.10×` (GiST wins) |
| `1M` | `W3` LIMIT 100 | `100` | **`0.04`** | `0.05` | `129.85` | `187.90` | `0.0003×` | `0.0004×` |
| `1M` | `W4` Cold First Query | `267,036` | — | `82.58` | **`24.58`** | — | — | **`3.36×`** |
| `12M` | `W1` Mid-Sel Count | `3,225,321` | `875.05` | `900.99` | **`126.28`** | `196.06` | **`6.93×`** | **`7.13×`** |
| `12M` | `W2` High-Sel Count | `30,333` | `801.72` | **`16.33`** | `140.67` | `215.93` | `5.70×` | `0.12×` (GiST wins) |
| `12M` | `W3` LIMIT 100 | `100` | **`0.04`** | **`0.04`** | `1,596.92` | `1,631.80` | `0.00003×` | `0.00003×` |
| `12M` | `W4` Cold First Query | `3,225,321` | — | `1,077.43` | **`186.66`** | — | — | **`5.77×`** |

---

## 3. 日本語要約（Secondary — 副次要約）

同一ハードウェア（Intel Core i5-8250U）・同一カーネル（WSL2 Linux 6.18、ext4）上で、本家 PostgreSQL 19.0 + PostGIS 3.7.1dev（Seq Scan および GiST インデックス）と純 Rust スタンドアロン版 AtgreSQL（Linux ビルド `649 KB`、`ldd` 依存 4 本のみ、`verify_checksum=true` 強制、`mmap=0`）を `100K` / `1M` / `12,078,505` 行で正面比較しました。全スケール・全ワークロードで **ヒット件数 100% 完全一致（乖離 0 件）** を確認しています。

- **AtgreSQL が圧勝した領域**:
  - **中選択率空間 COUNT（`W1`, ~26.7%）**: 100K で **`1.64 ms`**（対 PG GiST **`4.21×`**）、1M で **`13.22 ms`**（対 PG GiST **`5.85×`**）、12M で **`126.28 ms`**（対 PG SeqScan **`6.93×`** / 対 PG GiST **`7.13×`**）。
  - **コールド起動初回クエリ（`W4`）**: 12M で **`186.66 ms`** vs PG19 `1,077.43 ms`（**`5.77×`**）。
  - **構築時間・ディスク容量（12M）**: 構築 **`31.19s`** vs PG+GiST `115.16s`（**`3.69×` 高速**）、容量 **`1,461.50 MB`** vs `2,274.46 MB`（**`35.7%` 削減**）。
- **本家 PG19 + GiST が優位な領域（R026 改善点として誠実開示）**:
  - **高選択率狭域 BBox（`W2`, ~0.25%）**: 空間索引未実装の AtgreSQL v0.2.0 に対し、PG19 GiST が **`8.6×〜10.5×` 高速**（12M で `16.33 ms` vs `140.67 ms`；なお PG SeqScan `801.72 ms` に対しては AtgreSQL が `5.70×` 高速）。次期 R026 で 256KB チャンク単位の BBox ゾーンマップを導入予定。
  - **`LIMIT 100` 取得（`W3`）**: PG は早期打ち切り（`0.04 ms`）するのに対し、AtgreSQL v0.2.0 は全頁検証・全実体化後に `LIMIT` を適用しているため低速（R026 で `LIMIT` 押し下げ対応予定）。また Mode B の小規模クエリにおける約 `40 ms` 遅延は `TCP_NODELAY` 未設定によるものであり 1 行修正可能。
- **ガバナンス**: 正本リポジトリ未改変、`verdict: HOLD` / `human_gate: HUMAN_ONLY` を維持します。
