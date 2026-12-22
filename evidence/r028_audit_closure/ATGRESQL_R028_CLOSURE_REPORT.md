# AtgreSQL × Ingridge OS — R028 Audit Remediation & Closure Report

**Task ID:** `ATGRESQL_R028_AUDIT_REMEDIATION_AND_CLOSURE` (`2026-12-22`)  
**Governance:** `verdict: HOLD` | `human_gate: HUMAN_ONLY` | `allow_canonical_repo_mutation: false` | `authority_effect: NONE`

---

## 1. Executive Summary & Per-Gate Evidence Reconciliation (English — Primary)

All P0 (`REM_01..REM_04`) and P1 (`REM_05`) audit findings have been remediated in isolated sandbox builds (`-D warnings`, `0` external crates, `0` `mmap`, `verify_checksum=true`, Linux `ldd = 4` libs). No aggregate PASS is declared without direct raw evidence linkage:

| Gate | Status (Individual) | Linked Raw Evidence | Key Verified Result |
|---|---|---|---|
| **`G_INT_01`** (`REM_05` / License) | **PASS** | `R028_LICENSE_AND_BUILD_PROVENANCE_AUDIT.yaml` | AtgreSQL = `PostgreSQL` (`ldd = 4`), Adapter = `Apache-2.0`, `0` GPL/PostGIS, Windows & Linux binary SHA-256 pinned. |
| **`G_INT_02`** (`REM_01..04` / State & Hazards) | **PASS** | `R028_STATE_SPACE_CASES_AND_RECEIPTS.jsonl`, `R028_SNAPSHOT_FLOCK_GC_RECEIPT.yaml`, `R028_OUTPUT_ATOMICITY_RECEIPT.yaml`, `R028_ZONEMAP_3ORACLE_PARITY_RECEIPT.yaml` | OS kernel `flock`/`LockFileEx` protects live readers & reclaims immediately on `SIGKILL`/`TerminateProcess` (`1,000`-race `0` errors); `16 MiB` buffer cap fails closed (`TRIP 212` / `53200`); `0` partial rows on late corruption; `.atgz` `(epoch, segment_digest)` binding (`STALE -> TRIP 104`) + 3-oracle `0` mismatches; `8/8` reachable state cases executed 1:1. |
| **`G_INT_03`** (`REM_05` / Perf & Lifecycle) | **PASS** | `R028_PERFORMANCE_RAW_SAMPLES.jsonl` | `500` Mode A (`p50=0.3138 ms`, `p95=0.455 ms`, `p99=0.5851 ms`) + `500` Mode B `TCP_NODELAY` (`p50=1.0482 ms`, `p95=1.3931 ms`, `p99=1.709 ms`) verbatim raw samples + independent recalculation. |
| **`G_INT_04`** (`REM_05` / Sealing) | **PASS (`HOLD` / `HUMAN_ONLY`)** | `R028_SHA256SUMS.txt` | `7/7` deliverable files physically present and `100%` SHA-256 verified (`0` missing files). |

### Responsibility Boundary Statement (`REM_03` / ZoneMap)
Runtime enforces `(1)` `.atgz` whole-file FNV-1a verification and `(2)` strict `(epoch, segment_digest)` binding against `MANIFEST.atg` (`TRIP 104/105 HOLD` on mismatch). Detecting a checksum-valid forged BBox at runtime would require a full scan, contradicting ZoneMap semantics; BBox semantic soundness is instead enforced at build/compaction time via 3-oracle differential parity (`FULL_SCAN == ZONEMAP_PRUNED == SCALAR_REF`) and mandatory non-pruning of anomaly/final-partial chunks.

---

## 2. 日本語要約（Secondary — 副次要約）

R028 監査で指摘された P0（`REM_01〜04`）および P1（`REM_05`）をすべて隔離サンドボックス上で実装・実機検証し、生証跡と SHA-256 マニフェストを再封印しました（正本リポジトリ未改変、`verdict: HOLD` / `human_gate: HUMAN_ONLY` 維持）。

- **`REM_01`（OS カーネルファイルロック置換）**: リース／PID 確認方式を廃止し、Linux `flock(LOCK_SH / LOCK_EX|LOCK_NB)`・Windows `LockFileEx` へ置換。生存遅延リーダーのセグメント誤回収 `0` 件、`SIGKILL`/`TerminateProcess` 直後の即時回収、および `1,000` 回並列競合でのダングリング参照 `0` 件を実証しました。
- **`REM_02`（16 MiB 有界出力原子性）**: 出力バッファ上限 `16 MiB` を強制し、超過時は `TRIP_RESULT_BUFFER_EXCEEDED (212)`（Mode A `exit 11` / Mode B SQLSTATE `53200`）で Fail-Closed 拒否。最終頁遅延破損での部分行露出 `0` バイト・途中切断時のハンドルリーク `0` 件を確認しました。
- **`REM_03`（ZoneMap Epoch/ダイジェスト結合・責任境界明文化・3 オラクル一致）**: `.atgz` と `MANIFEST.atg` を `(epoch, segment_digest)` で厳密結合し、旧 Epoch 差し替えで即 `TRIP 104 HOLD`、3 オラクル差分（`UPDATED_ROW` / `FLOAT_BOUNDARY` / `FINAL_PARTIAL_PAGE`）で乖離 `0` 件を証明しました。
- **`REM_04 / REM_05`（状態空間 1:1 レシート・生標本 500×2・完全封印）**: 到達可能ケース `8/8` 件の 1:1 生レシート、Mode A/B 各 `500` 回生標本（Mode A `p50=0.3138 ms` / Mode B `p50=1.0482 ms`）、および `R028_LICENSE_AND_BUILD_PROVENANCE_AUDIT.yaml` を欠落 0 件で `R028_SHA256SUMS.txt` へ封印しました。
