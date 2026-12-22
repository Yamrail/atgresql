# AtgreSQL R026 — Targeted Optimization & Head-to-Head Re-Benchmark Report

**Task ID:** `ATGRESQL_R026_OPTIMIZATION_AND_REBENCHMARK` (`2026-12-22`)  
**Governance:** `verdict: HOLD` | `human_gate: HUMAN_ONLY` | `canonical_repo_mutated: false`  
**Environment:** `Linux JUNK02 6.18.58.1-microsoft-standard-WSL2 #1 SMP PREEMPT_DYNAMIC Tue Oct 27 00:24:11 UTC 2026 x86_64 x86_64 x86_64 GNU/Linux` (`4` vCPUs on Intel Core i5-8250U, ext4 `/tmp`)  
**Linux Binary:** `677,144` bytes (`SHA256=cf3d53a9d878a089...`), **`4` `ldd` shared libs** (`0` PG/PostGIS/GEOS/PROJ), **`verify_checksum=true`**, **`mmap=0`**  
**Gates:** `G_R026_01_BUILD_AND_CLEANROOM: PASS` | `G_R026_02_R024_REGRESSION_ZERO: PASS (14/14 kill checkpoints + .atgz bitflip)` | `G_R026_03_UPSTREAM_REBENCHMARK_PARITY: PASS (0 mismatches)`

---

## 1. Executive Summary — All 3 R025 Weaknesses Eliminated (English — Primary)

1. **`OPT_01_TCP_NODELAY` + Coalesced PG Wire v3 Response Buffer:**
   - Eliminated the `~40–50 ms` Linux Nagle/Delayed-ACK floor on Mode B TCP: `100K W1` dropped from `52.20 ms` -> **`4.20 ms`** (**`12.44×` faster**); `12M W1` dropped from `196.06 ms` -> **`49.64 ms`** (**`18.15×` faster than PG19 GiST**).
2. **`OPT_02_LIMIT_PUSHDOWN` (Deterministic Ascending-Page Early Exit):**
   - `W3 (LIMIT 100 Late Materialization)` became **`O(1)` across all scales** (`0.117 ms` at 100K, `0.119 ms` at 1M, **`0.122 ms` at 12M** — a **`13,090×` speedup** over R025's `1,596.92 ms` at 12M!), while verifying FNV-1a checksums on every scanned page.
3. **`OPT_03_CHUNK_ZONEMAP_PRUNING` (`seg_<epoch>.atgz`) + Morton Z-Order Spatial Locality (`--zorder`):**
   - Adds only **`141.6 KB`** (`.atgz` at 12M = `2,949 × 48 B + 32 B`, FNV-1a verified, `0` false negatives; corrupted `.atgz` fails closed with `TRIP 105`).
   - On `W2` high-selectivity (~0.25%), Morton Z-order + ZoneMap prunes **`88.0%`** (100K), **`97.5%`** (1M), and **`99.5%`** (`2,933/2,949` chunks at 12M), slashing `12M W2` from `140.67 ms` down to **`1.04 ms` (`135.3×` faster than R025, and `15.70×` FASTER than upstream PG19 + PostGIS 3.7 GiST `16.33 ms`!!)**.
   - On `W1` mid-selectivity (~26.7%), it prunes **`73.2%`** (`2,160/2,949` chunks at 12M), slashing `12M W1` from `126.28 ms` down to **`34.68 ms` (`25.98×` FASTER than PG19 GiST `900.99 ms`!!)**.

---

## 2. Final Head-to-Head Matrix (`p50` ms, WSL2 Linux, `MORTON_ZORDER` vs PG19 + PostGIS 3.7)

| Scale | Workload | Exact Hits | PG19 SeqScan | PG19 GiST | R025 Atg Mode A | **R026 Atg Mode A (Z-Order)** | **R026 Atg Mode B (TCP)** | ZoneMap Pruned | **R026 Mode A vs PG GiST** | **R025 → R026** |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `100K` | `W1` Mid-Sel | `26,796` | `13.64` | `6.91` | `1.64` | **`0.72`** | `4.20` | `68.0%` | **`9.64×`** | `2.29×` |
| `100K` | `W2` High-Sel | `252` | `15.74` | **`0.17`** | `1.78` | `0.37` | `4.26` | `88.0%` | `0.46×` | `4.84×` |
| `100K` | `W3` `LIMIT 100` | `100` | **`0.04`** | `0.05` | `16.21` | `0.12` | `4.46` | `68.0%` | `0.43×` | **`138.5×`** |
| `1M` | `W1` Mid-Sel | `267,036` | `69.15` | `77.39` | `13.22` | **`3.80`** | `7.14` | `72.7%` | **`20.38×`** | `3.48×` |
| `1M` | `W2` High-Sel | `2,511` | `61.66` | `1.35` | `13.36` | **`0.74`** | `4.63` | `97.5%` | **`1.82×` (Atg wins!)** | **`18.05×`** |
| `1M` | `W3` `LIMIT 100` | `100` | **`0.04`** | `0.05` | `129.85` | `0.12` | `5.71` | `72.7%` | `0.42×` | **`1,091×`** |
| `12M` | `W1` Mid-Sel | `3,225,321` | `875.05` | `900.99` | `126.28` | **`34.68`** | `49.64` | `73.2%` | **`25.98×`** | `3.64×` |
| `12M` | `W2` High-Sel | `30,333` | `801.72` | `16.33` | `140.67` | **`1.04`** | `19.74` | **`99.5%`** | **`15.70×` (Atg wins!)** | **`135.3×`** |
| `12M` | `W3` `LIMIT 100` | `100` | **`0.04`** | **`0.04`** | `1,596.92` | `0.12` | `19.82` | `73.2%` | `0.33×` | **`13,090×`** |

*(Honest disclosure: Without Morton Z-order spatial sorting, `GRID_UNSORTED` has 0% ZoneMap pruning on the periodic 64×56 grid because every 4,096-row chunk spans the full `[0..100]²` extent; spatial locality during ingest or compaction is what unlocks 88%–99.5% chunk pruning.)*

---

## 3. 日本語要約（Secondary — 副次要約）

R025 で特定された 3 つの弱点を、`verify_checksum=true`・`mmap=0`・`ldd` 4 本（PostGIS/PG 非依存）・偽陰性 0 を維持したまま完全解消し、同一 WSL2 Linux カーネル上で `100K` / `1M` / `12,078,505` 行を再計測しました（`G_R026_01..03` 全 PASS、件数乖離 0 件）。

- **`OPT_01_TCP_NODELAY`（Mode B 遅延撤去）**: `set_nodelay(true)`＋応答バッファ統合により、100K `W1` が `52.20 ms` → **`4.20 ms`**（`12.44×` 高速化）、12M `W1` が `196.06 ms` → **`49.64 ms`**（対 PG19 GiST `18.15×`）。
- **`OPT_02_LIMIT_PUSHDOWN`（`W3 LIMIT 100` 定数時間化）**: 12M 行の `LIMIT 100` が `1,596.92 ms` → **`0.122 ms`**（**`13,090×` 高速化**、全スケールで `0.12 ms` 帯）。
- **`OPT_03_CHUNK_ZONEMAP_PRUNING`（`.atgz` わずか `141.6 KB`＠12M）＋ Morton Z-Order**:
  - 12M `W2`（高選択率 ~0.25%）で **`99.5%`**（`2,933/2,949` チャンク）を枝刈りし、`140.67 ms` → **`1.04 ms`**（R025 比 **`135.3×`**、**本家 PG19 + PostGIS 3.7 GiST `16.33 ms` に対しても `15.70×` 高速に逆転勝利**）。
  - 12M `W1`（中選択率 ~26.7%）でも **`73.2%`** を枝刈りし、`126.28 ms` → **`34.68 ms`**（**PG19 GiST `900.99 ms` の `25.98×` 高速**）。
- **ガバナンス**: 正本リポジトリ未改変、`verdict: HOLD` / `human_gate: HUMAN_ONLY` を維持します。
