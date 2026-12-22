# AtgreSQL R029 — Adversarial Numerical Falsification & Audit Report

**Task ID:** `ATGRESQL_R029_BENCHMARK_FALSIFICATION_AND_ZIP_EXPORT`  
**Governance:** `mode: READ_ONLY_AUDIT_AND_EXPORT_ZIP` | `verdict: HOLD` | `human_gate: HUMAN_ONLY`  
**Raw Integrity Check:** `R025_SHA256SUMS.txt` (`3/3 PASS`), `R026_SHA256SUMS.txt` (`3/3 PASS`), `R028_SHA256SUMS.txt` (`7/7 PASS`). Raw sample arrays match stored JSON summary stats with **0 discrepancies**.

---

## 1. Executive Verdict Summary (English — Primary)

Independent recalculation confirms that **none of the raw sample files were fabricated or tampered with**, and AtgreSQL genuinely beats PostgreSQL 19 + PostGIS 3.7 by a wide margin on **mid-selectivity `W1` (`12M`: `17.27×` wall/wall, `18.16×` Mode B TCP vs PG wall, `25.98×` exec/exec; and `6.02×` wall/wall / `7.48×` exec/exec even on `GRID_UNSORTED`)**.

However, **3 headline claims FAIL adversarial scrutiny (`FALSIFIED_MUST_FIX`)** and **4 additional dimensions require mandatory qualifiers (`NEEDS_QUALIFIER`)** before any external publication or demo presentation:

| Axis | Verdict | Core Adversarial Finding |
|---|---|---|
| **F1** Sort & Clustering Asymmetry | **`FALSIFIED_MUST_FIX`** | R026 headline numbers compare **Morton Z-order sorted AtgreSQL** against **unclustered PG19 GiST**. On identical `GRID_UNSORTED` layouts, `12M W1` drops from `25.98×` to **`7.48×` (`exec/exec`) / `6.02×` (`wall/wall`)**, and `12M W2` **reverses from `15.70×` win to `0.12×` (`8.0×` SLOWER than PG19 GiST)**. |
| **F2** Timing Boundary (Apples-to-Oranges) | **`FALSIFIED_MUST_FIX`** | R026's `1.04 ms` (`12M W2`) and `34.68 ms` (`12M W1`) are **`execution_ms` only**, omitting AtgreSQL Mode A's **`~15–17 ms` `planning_ms`** (snapshot pin + `.atgz` load/checksum). On apples-to-apples **`wall_ms` (`planning + execution`)**, `12M W2` **reverses to `0.98×` (`16.75 ms` Atg vs `16.44 ms` PG19 GiST)**, and Mode B TCP is **`0.83×` (`19.74 ms` vs `16.44 ms`)**. Similarly `12M W3` R025→R026 is `111.4×` on `wall_ms` (vs `13,068×` on `execution_ms`). |
| **F3** PostgreSQL Configuration Handicap | **`NEEDS_QUALIFIER`** | PG19 ran with `shared_buffers = 256MB` (11% of the 2,274 MB 12M dataset) and `max_parallel_workers_per_gather = 2` (max 3 processes vs AtgreSQL's 4 threads). On `1M/12M W1`, PG19 chose **Parallel Seq Scan** (`Gather -> Seq Scan`), NOT GiST. On `12M W2`, PG19 used `Bitmap Heap Scan` (lossy GiST + unclustered heap fetch), not `Index Only Scan`. |
| **F4** ZoneMap Skip vs Checksum Claim | **`NEEDS_QUALIFIER`** | On `12M W2` (`MORTON_ZORDER`), `2,933/2,949` chunks (`99.46%`) are skipped via `.atgz`. Only `.atgz` (`141.6 KB`) and the **`16` scanned chunks (`0.54%`)** are FNV-1a verified per query—NOT all 12M rows/pages. |
| **F5** R028 Scale Conflation | **`FALSIFIED_MUST_FIX`** | R028's 500-sample latencies (`Mode A p50 = 0.3138 ms`, `Mode B p50 = 1.0482 ms`) were measured on **`10,000` rows (`10K`, Windows native, `MORTON_ZORDER`, warm)** (`run_r028_closure.py:359`) — **1,208× smaller** than 12M, and the JSONL file omits row count and OS metadata. |
| **F6** Storage & Cache Footprint | **`NEEDS_QUALIFIER`** | `CountOnly` reads only `.atg8` (`773 MB` vs PG `2,274 MB`, `2.94×` smaller). Furthermore, `W4_COLD_SESSION_FIRST_QUERY` does **NOT** drop Linux page cache (`drop_caches` is never called); it measures cold process/session startup over a **warm OS page cache**. True cold-disk 12M performance is **`UNKNOWN`**. |
| **F7** Exact Result & Semantic Parity | **`NEEDS_QUALIFIER`** | `W1`/`W2` `COUNT(*)` parity is `100%` exact across all scales/layouts. However, `W3 (LIMIT 100)` only verified `len(rows) == 100` — **NOT** `row_id` set or WKB byte equality (and without `ORDER BY`, `MORTON_ZORDER` returns a different 100-row subset than PG). |

---

## 2. Mandatory Pre-Publication / Demo Fixes

1. **Retract unqualified "`12M W2: 15.70× faster than PG19 GiST`":** Replace with both metrics side by side:
   - Scan-execution-only (`execution_ms`, Morton Z-order): `1.04 ms` vs `16.33 ms` (`15.70×`, excluding `~15.7 ms` AtgreSQL snapshot/ZoneMap `planning_ms`).
   - Total query wall time (`wall_ms = planning + execution`, Morton Z-order): **`16.75 ms` vs `16.44 ms` (`0.98×`, parity / slightly slower)**; Mode B TCP **`19.74 ms` (`0.83×`)**.
   - Unsorted (`GRID_UNSORTED` vs unclustered PG19 GiST): **`130.99 ms` exec / `160.95 ms` wall (`0.12×` / `0.10×`, slower than PG19 GiST)**.
2. **Qualify `12M W1` (`25.98×`):** State explicitly that PG19 executed **Parallel Seq Scan (2 workers)** rather than GiST, that `wall_ms` vs `wall_ms` is **`17.27×` (`52.19 ms` vs `901.13 ms`)**, Mode B TCP vs PG wall is **`18.16×` (`49.63 ms` vs `901.13 ms`)**, and unsorted `GRID_UNSORTED` vs PG is **`7.48×` exec / `6.02×` wall**.
3. **Fix rounding drift on `12M W3`:** Report exact `13,068×` (`1596.9247 / 0.1222`, `execution_ms` only) alongside `111.4×` (`wall_ms`: `1618.24 ms -> 14.53 ms`) and note PG19 `W3` is still faster (`0.042 ms` exec / `0.131 ms` wall).
4. **Separate R028 (`10K` Windows) from R025/R026 (`100K/1M/12M` WSL2):** Always tag `Mode A 0.3138 ms / Mode B 1.0482 ms` with `(10,000 rows, Windows native, Morton Z-order, warm persistent session)`.
5. **Re-label `W4`:** Rename from "Cold Query" to "Cold-Session / Warm-Page-Cache First Query" and mark true `drop_caches` cold-disk latency as `UNKNOWN`.
6. **Qualify Checksum Scope:** State `verify_checksum=true (.atgz whole-file FNV-1a + per-page FNV-1a on all scanned non-pruned chunks; 0.54% of chunks scanned on 12M W2)`.

---

## 3. 日本語要約（Secondary — 副次要約）

R025 / R026 / R028 の SHA256SUMS（計 13 件）は全件一致し、生標本配列と格納済み統計値の計算誤差は **0 件** でした。しかし、7 軸の敵対的反証により、公開・デモ表示前に必ず修正・注記すべき **3 件の `FALSIFIED_MUST_FIX`** と **4 件の `NEEDS_QUALIFIER`** が判明しました。

1. **【F2: 最重要・計測区間の非対称】`12M W2` の `15.70×` 勝利は `wall_ms` 基準で逆転（`0.98×`）**
   - R026 表の `1.04 ms` はスキャン実行時間のみ（`execution_ms`）であり、AtgreSQL Mode A 自身の **`planning_ms`（約 `15.7 ms`：スナップショット固定＋`.atgz` 検証）を除外**しています。
   - `planning + execution` の **`wall_ms` 同士** で比較すると、AtgreSQL `16.75 ms` vs PG19 GiST `16.44 ms`（**`0.98×`**）、Mode B TCP は `19.74 ms`（**`0.83×`**）となり、**高選択率 `W2` では PG19 GiST に勝てていません**。
   - 一方、中選択率 `12M W1` は `wall_ms` 同士でも **`17.27×`**（`52.19 ms` vs `901.13 ms`）、Mode B TCP でも **`18.16×`**（`49.63 ms` vs `901.13 ms`）と**正味の大幅優位が維持**されます。
2. **【F1: 物理整列の非対称】Morton Z-Order あり vs PG19 未 CLUSTER**
   - 同一の未整列条件（`GRID_UNSORTED`）同士では、`12M W1` は `25.98×` ではなく **`7.48×`（exec）/ `6.02×`（wall）**、`12M W2` は **`0.12×`（PG19 GiST より 8 倍遅い）** になります。PG19 側で `CLUSTER` を実施していない前提を明記する必要があります。
3. **【F5: スケール混同】R028 の `0.3138 ms` / `1.0482 ms` は `10,000` 行・Windows 実測**
   - `run_r028_closure.py:359` より、R028 の 500 回標本は **1 万行（12M の 1/1,208）かつ Windows ネイティブ** の数値であり、12M WSL2 の表と並べる場合はスケール・OS を必ず明記する必要があります。
4. **【F3 / F4 / F6 / F7: 要注記】**
   - **F3**: PG19 は `shared_buffers=256MB`・`max_parallel_workers_per_gather=2`（Atg は 4 スレッド）。`1M/12M W1` で PG19 は GiST ではなく Parallel Seq Scan を選択。
   - **F4**: `12M W2` で FNV-1a ページ検証が走るのは非枝刈りの `16/2,949` チャンク（`0.54%`）＋ `.atgz` 全体（`141.6 KB`）。
   - **F6**: `W4` は `drop_caches` を行っておらず「ウォームページキャッシュ上の新規プロセス起動」計測。真のコールドディスク性能は `UNKNOWN`。
   - **F7**: `W1/W2` の `COUNT(*)` は 100% 一致。`W3 (LIMIT 100)` は件数 `== 100` のみ検証済みで、`row_id`・WKB 内容一致は未検証。
