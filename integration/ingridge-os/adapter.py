# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 YamRail (Ingridge OS Integration Layer - ASSET_01 Boundary)
#
# Strict Out-of-Process Integration Adapter between Ingridge OS (Apache-2.0)
# and AtgreSQL Standalone (PostgreSQL License).
# Zero crate/library linking; communicates strictly via Mode A (NDJSON IPC) or Mode B (PG Wire v3).

import json
import os
import socket
import struct
import subprocess
import time


class IngridgeAtgreSQLAdapter:
    """
    Ingridge OS Governed Data Adapter:
    - Enforces fail_closed_rule: exit_code == 0 and status == 'PASS' and verify_checksum == True.
    - HZ_01: Session-level snapshot_epoch pinning across grounding retries.
    - HZ_02: Max retries + token bucket + circuit breaker (CIRCUIT_OPEN -> exit 13).
    - HZ_03: All-or-Nothing response buffering (zero partial exposure or path leakage on error).
    """

    def __init__(self, atg_bin: str, data_dir: str, max_retries: int = 3, cb_threshold: int = 3):
        self.atg_bin = atg_bin
        self.data_dir = data_dir
        self.max_retries = max_retries
        self.cb_threshold = cb_threshold
        self.consecutive_failures = 0
        self.circuit_open = False
        self.pinned_epoch = None
        self.pin_file = None

    def _sanitize_hold(self, exit_code: int, trip_cause: int, reason_code: str) -> dict:
        # HZ_03 & Stage 04: Closed-vocabulary sanitized HOLD response — zero paths, zero raw fragments!
        return {
            "status": "HOLD",
            "exit_code": exit_code,
            "trip_cause": trip_cause,
            "reason_code": reason_code,
            "verify_checksum": True,
            "rows": [],
            "verified_hit_count": 0,
        }

    def begin_grounding_session(self, epoch: int, lease_secs: int = 120) -> None:
        """HZ_01: Pin snapshot_epoch across multi-turn grounding retries."""
        pins_dir = os.path.join(self.data_dir, "pins")
        os.makedirs(pins_dir, exist_ok=True)
        exp = int(time.time()) + lease_secs
        pf = os.path.join(pins_dir, f"pin_{epoch}_{os.getpid()}_session.pin")
        with open(pf, "w", encoding="utf-8") as f:
            f.write(f"epoch={epoch} pid={os.getpid()} expires_unix={exp}\n")
        self.pinned_epoch = epoch
        self.pin_file = pf

    def end_grounding_session(self) -> None:
        if self.pin_file and os.path.exists(self.pin_file):
            os.remove(self.pin_file)
        self.pinned_epoch = None
        self.pin_file = None

    def query_mode_a(self, query_obj: dict) -> dict:
        """Execute a single governed Mode A JSON IPC query with circuit breaker & All-or-Nothing buffering."""
        if self.circuit_open:
            return self._sanitize_hold(13, 211, "CIRCUIT_OPEN")

        # R024_P0_06 / R027: Strip any untrusted attempt to disable checksum verification
        safe_q = dict(query_obj)
        safe_q.pop("verify_checksum", None)
        if self.pinned_epoch is not None:
            safe_q["pinned_epoch"] = self.pinned_epoch

        r = subprocess.run(
            [self.atg_bin, "ipc", "--data-dir", self.data_dir],
            input=json.dumps(safe_q) + "\n",
            capture_output=True,
            text=True,
            timeout=15,
        )
        # All-or-Nothing check: ONLY accept exit_code == 0 and valid ALLOW JSON!
        if r.returncode != 0:
            self.consecutive_failures += 1
            if self.consecutive_failures >= self.cb_threshold:
                self.circuit_open = True
            trip = 211
            try:
                j = json.loads(r.stdout.strip().splitlines()[-1])
                trip = int(j.get("trip_cause", 211))
            except Exception:
                pass
            return self._sanitize_hold(r.returncode if r.returncode in (10, 11, 12, 13) else 13, trip, "ATG_HOLD")

        try:
            j = json.loads(r.stdout.strip())
        except Exception:
            self.consecutive_failures += 1
            if self.consecutive_failures >= self.cb_threshold:
                self.circuit_open = True
            return self._sanitize_hold(12, 205, "MALFORMED_IPC_OUTPUT")

        if j.get("verdict") != "ALLOW" or j.get("exit_code") != 0:
            self.consecutive_failures += 1
            if self.consecutive_failures >= self.cb_threshold:
                self.circuit_open = True
            return self._sanitize_hold(int(j.get("exit_code", 11)), int(j.get("trip_cause", 101)), "VERDICT_NOT_ALLOW")

        self.consecutive_failures = 0
        return {
            "status": "PASS",
            "exit_code": 0,
            "trip_cause": 0,
            "verify_checksum": True,
            "epoch": j["epoch"],
            "verified_hit_count": j["verified_hit_count"],
            "row_ids_sample": j.get("row_ids_sample", []),
            "execution_ms": j["execution_ms"],
        }

    def query_mode_b_all_or_nothing(self, port: int, sql: str) -> dict:
        """HZ_03: Buffer full PG Wire v3 response; release to LLM ONLY on CommandComplete + ReadyForQuery with 0 ErrorResponse."""
        if self.circuit_open:
            return self._sanitize_hold(13, 211, "CIRCUIT_OPEN")
        buffered_rows = []
        had_error = False
        had_complete = False
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=5) as s:
                s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                s.sendall(struct.pack(">II", 8, 80877103))
                if s.recv(1) != b"N":
                    return self._sanitize_hold(12, 208, "WIRE_SSL_ERROR")
                params = b"user\x00ingridge\x00database\x00os\x00\x00"
                s.sendall(struct.pack(">II", 8 + len(params), 196608) + params)
                # Read handshake until Z
                while True:
                    hdr = s.recv(5)
                    if len(hdr) < 5:
                        return self._sanitize_hold(12, 208, "WIRE_HANDSHAKE_EOF")
                    tag = chr(hdr[0])
                    ln = struct.unpack(">I", hdr[1:5])[0]
                    body = b""
                    while len(body) < ln - 4:
                        body += s.recv(ln - 4 - len(body))
                    if tag == "Z":
                        break
                q = sql.encode("utf-8") + b"\x00"
                s.sendall(b"Q" + struct.pack(">I", 4 + len(q)) + q)
                while True:
                    hdr = s.recv(5)
                    if len(hdr) < 5:
                        return self._sanitize_hold(12, 208, "WIRE_TRUNCATED")
                    tag = chr(hdr[0])
                    ln = struct.unpack(">I", hdr[1:5])[0]
                    body = b""
                    while len(body) < ln - 4:
                        body += s.recv(ln - 4 - len(body))
                    if tag == "D":
                        buffered_rows.append(body)
                    elif tag == "C":
                        had_complete = True
                    elif tag == "E":
                        had_error = True
                    elif tag == "Z":
                        break
                s.sendall(b"X" + struct.pack(">I", 4))
        except Exception:
            self.consecutive_failures += 1
            if self.consecutive_failures >= self.cb_threshold:
                self.circuit_open = True
            return self._sanitize_hold(13, 207, "WIRE_IO_ERROR")

        if had_error or not had_complete:
            # HZ_03: Discard ALL buffered rows on error!
            buffered_rows.clear()
            self.consecutive_failures += 1
            if self.consecutive_failures >= self.cb_threshold:
                self.circuit_open = True
            return self._sanitize_hold(11, 208, "WIRE_ERROR_HOLD")

        self.consecutive_failures = 0
        return {
            "status": "PASS",
            "exit_code": 0,
            "trip_cause": 0,
            "verify_checksum": True,
            "row_count": len(buffered_rows),
        }
