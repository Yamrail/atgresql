# ATGRESQL R021 — Intel Core i5 Real-Hardware Verification & Benchmark Report

**Task ID:** `ATGRESQL_ANTIGRAVITY_I5_HARDWARE_VERIFICATION_R021`  
**Date:** `2026-12-22`  
**Governance:** `mode: SANDBOX_BUILD_AND_MEASURE` | `governance_status: HOLD` | `human_gate: HUMAN_ONLY` | `allow_canonical_repo_mutation: false` | `allow_canonical_promotion: false`  
**I/O Policy:** `mmap` strictly prohibited (`0` calls); Win32 `FileExt::seek_read` (POSIX `pread` equivalent) only.  
**Predecessor Immutability:** `R011`, `R013`, `R014`, `R015`, `R016` manifests verified `5/5` byte-for-byte unchanged.

---

## 1. Executive Summary & Gate Verdicts (English — Primary)

| Gate | Scope | Verdict | Measured Evidence |
|---|---|---|---|
| **`G_DESIGN_03`** (`P1` / `R019_P0_06`) | T6 65-row discrepancy (`26,796` vs `26,861`) | **ROOT-CAUSED (`0` unexplained)** | `100%` (`65/65` rows) caused by `H2` trailing partial-page (`page_seq=446`) index reset bug in `scripts/r011_p2_02_atgresql_runner.py:117-126`. `0` defect in `atgresql-core` or PostGIS 3.7. |
| **`G_PERF_01`** | FNV-1a 64-bit Bit-Exact Parity | **PASS** | `0` bit mismatches across all-zero, all-`0xFF`, header offset bit-flips, `[16..24]` checksum bit-flip, byte `8191`, and batch sizes `{1,2,3,5,7,31,32,33}`. |
| **`G_PERF_02`** | AVX2 vs Scalar SoA Semantic Parity | **PASS** | `0` `u128` HitMask or `TripCause` mismatches across partial pages `{0..128}`, NaN/±Inf, inverted BBox, SRID mismatch (`HOLD 101`), EMPTY, and tombstone consistency (`HOLD 108`). |
| **`G_PERF_03`** | Parallel Pipeline Determinism | **PASS** | Exact hit count & `row_id` order across workers `{1,2,4,8}`; deterministic lowest-`page_seq` error reporting on multi-chunk concurrent faults. |
| **`G_PERF_04`** | i5 Benchmark Matrix & Crossover Thresholds | **PASS (`336` cells × `N=25`)** | `8,400` measured runs (`5` warmups + `25` samples each, `0` oracle mismatches). Up to **`5.69×`** (`16MB`) / **`5.33×`** (`128MB`) end-to-end speedup over scalar baseline. |
| **`G_PERF_05`** | Hardware Scalar Fallback | **PASS** | Forced scalar fallback path bit-identical across all tests & worker counts with `0` faults. |

---

## 2. Target Hardware Profile (`P0` — `hardware_profile_i5.json`)

- **CPU:** `Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz` (Kaby Lake-R, 4 physical cores / 8 logical threads)
- **Caches:** L1 `256 KiB` (`4 × 32 KiB I + 32 KiB D`), L2 `1,024 KiB` (`4 × 256 KiB`), **L3 `6,144 KiB` (`6 MiB` shared)**
- **ISA Flags Verified:** `SSE4.1`, `SSE4.2`, `AVX`, `AVX2`, `FMA`, `BMI1`, `BMI2`, `POPCNT`, `AES`, `F16C` (`AVX-512: false`)
- **RAM / OS / Disk:** `39.86 GiB` RAM (`Dell Latitude 5590`), `Windows 11 Pro 10.0.26300`, `ADATA SU650` SATA SSD
- **Toolchain:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`, `--release` (`opt-level=3`, `lto=thin`, `RUSTFLAGS="-C target-cpu=native"`), `0` external crates.

---

## 3. P1 — T6 65-Row Discrepancy Root Cause (`t6_parity_rca_result.yaml`)

- **Observed:** PostGIS 3.7 `&&` = **`26,796`** vs ATG8 sidecar = **`26,861`** (`+65` rows on `[0, 50] × [0, 50]`, SRID `4326`).
- **Confirmed Root Cause (`H2_DATASET_GENERATION_MISMATCH` — `65/65` rows, `0` unexplained):**
  - `100,000` rows ÷ `224` rows/page = `446` full pages (`99,904` rows) + `1` partial trailing page (`page_seq = 446`, `96` rows, `id = 99,905..100,000`).
  - In PostgreSQL `r011_bench_100k`, `idx = 99,904..99,999` yields `y_idx ∈ {49, 50}` (`gy ∈ {87.5, 89.2857} > 50.0`) -> **`0` hits**.
  - In `scripts/r011_p2_02_atgresql_runner.py:119-125`, `build_uniform_sidecar` erroneously used local slot `j = 0..95` instead of `global_idx = 99,904 + j`, resetting `gy` to `{0.0, 1.7857} <= 50.0` and producing `33 (j=0..32) + 32 (j=64..95) = 65` false-positive rows exclusively on page `446`.
  - `H1` (`BOX2D` float4 rounding): **`0` rows** (`PG f64 == PG f32 == 26,796`). `H3` (query parsing): **`0` rows**. `H4` (`core.rs` bug): **`0` rows**.

---

## 4. P3 — Real i5 Benchmark Matrix & Key Architectural Findings (`r019_i5_bench_raw.json`)

### 4.1 `COUNT_ONLY_QUERY` End-to-End Scaling (`8KB` to `128MB`, `N=25`, `R-7` quantiles)

| Size (Pages) | `SCALAR_FNV_REF` p50 (p95) ms | `INTERLEAVED_FNV` (1C) p50 ms / Speedup | `AVX2_SOA_FILTER` (1C+IL) p50 (p95) ms / Speedup | `MULTICORE` (4C Scalar) p50 ms / Speedup | `HYBRID_SIMD_MC` (4C+IL+AVX2) p50 (p95) ms / GB/s / Speedup |
|---|---:|---:|---:|---:|---:|
| `8KB` (1p) | `0.021` (`0.058`) | `0.022` (`0.99×`) | **`0.020`** (`0.024`) / **`1.07×`** | `0.198` (`0.11×`) | `0.176` (`0.309`) / `0.05 GB/s` / `0.12×` |
| `32KB` (4p) | `0.085` (`0.147`) | `0.058` (`1.46×`) | **`0.052`** (`0.114`) / **`1.65×`** | `0.237` (`0.36×`) | `0.225` (`0.287`) / `0.15 GB/s` / `0.38×` |
| `64KB` (8p) | `0.103` (`0.197`) | `0.045` (`2.27×`) | **`0.037`** (`0.129`) / **`2.80×`** | `0.271` (`0.38×`) | `0.194` (`0.283`) / `0.34 GB/s` / `0.53×` |
| `128KB` (16p) | `0.197` (`0.202`) | `0.082` (`2.41×`) | **`0.064`** (`0.065`) / **`3.08×`** | `0.360` (`0.55×`) | `0.294` (`0.862`) / `0.45 GB/s` / `0.67×` |
| `256KB` (32p) | `0.394` (`0.484`) | `0.153` (`2.57×`) | **`0.117`** (`0.117`) / **`3.37×`** | `0.531` (`0.74×`) | `0.310` (`0.400`) / `0.84 GB/s` / `1.27×` |
| `1MB` (128p) | `1.531` (`1.807`) | `0.609` (`2.51×`) | **`0.451`** (`0.509`) / **`3.39×`** | `0.867` (`1.77×`) | `0.574` (`1.100`) / `1.83 GB/s` / `2.67×` |
| `16MB` (2,048p) | `28.197` (`29.978`) | `12.897` (`2.19×`) | `10.506` (`11.011`) / `2.68×` | `8.264` (`3.41×`) | **`4.954`** (`10.328`) / **`3.39 GB/s`** / **`5.69×`** |
| `128MB` (16,384p) | `230.702` (`240.255`) | `107.809` (`2.14×`) | `87.185` (`90.550`) / `2.65×` | `64.191` (`3.59×`) | **`43.263`** (`44.982`) / **`3.10 GB/s`** / **`5.33×`** |

### 4.2 FNV-1a Checksum Bottleneck (`CHECKSUM_ONLY`: Scalar ILP vs Emulated AVX2)

| Size | `SCALAR_FNV_REF` (GB/s) | `INTERLEAVED_FNV` 4-way Scalar ILP (GB/s / Speedup) | `AVX2_PAGE_VALIDATION` Emulated `vpmuludq` (GB/s / Speedup) | `HYBRID` 4C + 4-way ILP (GB/s / Speedup) |
|---|---:|---:|---:|---:|
| `256KB` | `0.79 GB/s` | **`2.60 GB/s` (`3.31×`)** | `1.10 GB/s` (`1.40×`) | `0.85 GB/s` (`1.08×`) |
| `1MB` | `0.80 GB/s` | **`2.72 GB/s` (`3.41×`)** | `1.10 GB/s` (`1.37×`) | `1.88 GB/s` (`2.35×`) |
| `16MB` | `0.67 GB/s` | **`1.85 GB/s` (`2.75×`)** | `0.89 GB/s` (`1.32×`) | **`3.08 GB/s` (`4.57×`)** |
| `128MB` | `0.67 GB/s` | **`1.74 GB/s` (`2.61×`)** | `0.87 GB/s` (`1.30×`) | **`2.69 GB/s` (`4.04×`)** |

**Key Finding:** Because Kaby Lake-R AVX2 lacks native 64-bit integer multiply (`vpmullq`), emulated AVX2 FNV-1a (`1.10 GB/s`) is **`2.47×` slower** than 4-way scalar ILP `INTERLEAVED_FNV` (`2.72 GB/s`). R019 MUST pair **4-way scalar ILP `INTERLEAVED_FNV`** for page checksums with **AVX2 `__m256d` SIMD** for SoA BBox/SRID filtering.

### 4.3 L2 / L3 Cache Wall (Memory Bandwidth Cliff at 6 MiB L3)

- On `BBOX_FILTER_ONLY` (1C AVX2), throughput scales cleanly through L2/L3: `0.78 GB/s` (`8KB`) -> `3.81 GB/s` (`64KB`) -> `6.70 GB/s` (`256KB`) -> **`7.50 GB/s` peak at `1MB`** (`2.05×` over scalar).
- Once the dataset overflows the **`6 MiB` L3 cache** (`16MB` and `128MB`), single-core AVX2 bandwidth drops **`2.4×`** to **`3.40 GB/s` (`16MB`)** and **`3.13 GB/s` (`128MB`)** — directly exposing the DRAM / OS `seek_read` memory wall.

### 4.4 Determined Dispatch Thresholds for Intel Core i5-8250U (`G_PERF_04`)

| Dispatch Knob | Measured Crossover (`p50` AND `p95` beat baseline) | Recommended Production Constant (i5-8250U) | Rationale |
|---|---|---|---|
| **`threshold_pages_interleaved_fnv`** | `4 pages` (`32 KB`) | **`4 pages` (`32,768 bytes`)** | 4-way ILP gives `1.86×` at `32KB`, `3.41×` at `1MB`; `<4` pages cleanly uses scalar with `0` overhead. |
| **`threshold_pages_simd` (`AVX2_SOA_FILTER`)** | `1 page` (`8 KB`, full query) / `8 pages` (`64 KB`, pure filter) | **`1 page` (`8,192 bytes`)** | Zero setup cost; never regresses at `8KB`, scales to `2.05×` pure filter and `3.39×` combined at `1MB`. |
| **`threshold_pages_parallel` (4-core `HYBRID` vs 1-core `AVX2`)** | Between `128 pages` (`1 MB`) and `2,048 pages` (`16 MB`) | **`256 pages` (`2,097,152 bytes` / 8 chunks)** *(conservative: `512 pages` / `4 MB` without persistent pool)* | Windows `std::thread::scope` overhead (`~0.18 ms`) makes 4-core slower than 1-core SIMD for `8KB..1MB` (edge/LLM small queries MUST remain single-core). Above `2–4 MB`, 4-core `HYBRID` reaches **`5.33×–5.69×`** (`3.10–3.39 GB/s`). |

---

## 5. 日本語要約（Secondary — 副次要約）

本レポートは、Intel Core i5-8250U（4 物理コア / 8 スレッド、L3 6 MiB、AVX2 対応、Windows 11 Pro、`rustc 1.100.1`、`mmap` 全面禁止・Win32 `seek_read` のみ）実機上での R021 検証結果を集約したものです。

1. **P1（T6 65件乖離 `26,796` vs `26,861` の完全特定・未説明 0 件）**: `scripts/r011_p2_02_atgresql_runner.py`（119–125 行）の `build_uniform_sidecar` が最終端数ページ（`page_seq=446`, `rem_rows=96`）でグローバル行番号ではなくローカル添字 `j=0..95` を使ったため、`gy` が `87.5/89.29` から `0.0/1.79` へ折り返され、正確に `33 + 32 = 65` 件の偽陽性が発生していたことを確定しました（`atgresql-core`・PostGIS 3.7 ともに欠陥なし、修正後は `26,796 == 26,796` 完全一致）。
2. **P2（パリティゲート `G_PERF_01 / 02 / 03 / 05` 全件 PASS）**: 64-bit FNV-1a ビット完全一致、AVX2 SoA フィルタと U04 9 次元エッジケースの `u128` HitMask・`TripCause` 完全一致、マルチコア決定論性（最小 `page_seq` エラー報告含む）、および強制 Scalar フォールバックすべてでミスマッチ `0` 件を確認しました。
3. **P3（i5 実機 336 条件 × N=25 計測とディスパッチ閾値確定）**:
   - **FNV-1a の鍵**: Kaby Lake-R には AVX-512 `vpmullq` がないため、4 ページ並列の Scalar ILP（`INTERLEAVED_FNV`、`1MB` で `2.72 GB/s` / `3.41×`）がエミュレート AVX2（`1.10 GB/s`）を **2.47 倍上回ります**。よって **チェックサムは `INTERLEAVED_FNV`＋SoA フィルタは `AVX2`** のハイブリッド構成が最適です。
   - **6 MiB L3 キャッシュの壁**: `BBOX_FILTER_ONLY`（1 コア AVX2）は L3 内の `1MB` で **`7.50 GB/s`** に達した後、L3 溢れの `16MB` で `3.40 GB/s`、`128MB` で `3.13 GB/s` へ低下（約 2.4 倍のメモリウォール）します。
   - **実測ディスパッチ閾値**: `INTERLEAVED_FNV` は **`>= 4 pages (32KB)`**、`AVX2_SOA_FILTER` は **`>= 1 page (8KB)`**、マルチコア並列（4 物理コア `HYBRID`）は `8KB〜1MB` 帯ではスレッド起動コスト（約 `0.18 ms`）で単一コア SIMD に負けるため **`>= 256〜512 pages (2〜4 MB)`** を採用すべきです（`16MB` で **`5.69×` / `3.39 GB/s`**、`128MB` で **`5.33×` / `3.10 GB/s`** を実測）。
- **ガバナンス**: 正本リポジトリおよび `R011`〜`R016` マニフェストは 1 バイトも未改変であり、`governance_status: HOLD` / `human_gate: HUMAN_ONLY` を維持します。
