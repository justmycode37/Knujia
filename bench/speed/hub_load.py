#!/usr/bin/env python3
"""Measure Knujia hub CPU, disk I/O, and network I/O under realistic 22-agent load and at idle."""

import argparse
import ctypes
import hashlib
import json
import os
import random
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# --- macOS proc_pid_rusage ---

class RUsageInfoV4(ctypes.Structure):
    _fields_ = [
        ("ri_uuid", ctypes.c_uint8 * 16),
        ("ri_user_time", ctypes.c_uint64),
        ("ri_system_time", ctypes.c_uint64),
        ("ri_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_interrupt_wkups", ctypes.c_uint64),
        ("ri_pageins", ctypes.c_uint64),
        ("ri_wired_size", ctypes.c_uint64),
        ("ri_resident_size", ctypes.c_uint64),
        ("ri_phys_footprint", ctypes.c_uint64),
        ("ri_proc_start_abstime", ctypes.c_uint64),
        ("ri_proc_exit_abstime", ctypes.c_uint64),
        ("ri_child_user_time", ctypes.c_uint64),
        ("ri_child_system_time", ctypes.c_uint64),
        ("ri_child_pkg_idle_wkups", ctypes.c_uint64),
        ("ri_child_interrupt_wkups", ctypes.c_uint64),
        ("ri_child_pageins", ctypes.c_uint64),
        ("ri_child_elapsed_abstime", ctypes.c_uint64),
        ("ri_diskio_bytesread", ctypes.c_uint64),
        ("ri_diskio_byteswritten", ctypes.c_uint64),
        ("ri_cpu_time_qos_default", ctypes.c_uint64),
        ("ri_cpu_time_qos_maintenance", ctypes.c_uint64),
        ("ri_cpu_time_qos_background", ctypes.c_uint64),
        ("ri_cpu_time_qos_utility", ctypes.c_uint64),
        ("ri_cpu_time_qos_legacy", ctypes.c_uint64),
        ("ri_cpu_time_qos_user_initiated", ctypes.c_uint64),
        ("ri_cpu_time_qos_user_interactive", ctypes.c_uint64),
        ("ri_billed_system_time", ctypes.c_uint64),
        ("ri_serviced_system_time", ctypes.c_uint64),
        ("ri_logical_writes", ctypes.c_uint64),
        ("ri_lifetime_max_phys_footprint", ctypes.c_uint64),
        ("ri_instructions", ctypes.c_uint64),
        ("ri_cycles", ctypes.c_uint64),
        ("ri_billed_energy", ctypes.c_uint64),
        ("ri_serviced_energy", ctypes.c_uint64),
        ("ri_interval_max_phys_footprint", ctypes.c_uint64),
        ("ri_runnable_time", ctypes.c_uint64),
    ]

class MachTimebaseInfo(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]

_lib = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
_tb = MachTimebaseInfo()
_lib.mach_timebase_info(ctypes.byref(_tb))
_TICK_TO_MS = (_tb.numer / _tb.denom) / 1e6

def rusage(pid: int) -> dict:
    info = RUsageInfoV4()
    rc = _lib.proc_pid_rusage(pid, 4, ctypes.byref(info))
    if rc != 0:
        raise RuntimeError(f"proc_pid_rusage({pid}) failed: {rc}")
    return {
        "user_ms": info.ri_user_time * _TICK_TO_MS,
        "sys_ms": info.ri_system_time * _TICK_TO_MS,
        "cpu_ms": (info.ri_user_time + info.ri_system_time) * _TICK_TO_MS,
        "disk_read": info.ri_diskio_bytesread,
        "disk_write": info.ri_diskio_byteswritten,
        "logical_write": info.ri_logical_writes,
        "wakeups": info.ri_pkg_idle_wkups + info.ri_interrupt_wkups,
        "phys_mb": info.ri_phys_footprint / (1024 * 1024),
        "rss_mb": info.ri_resident_size / (1024 * 1024),
    }

def rusage_delta(a: dict, b: dict) -> dict:
    return {
        "user_ms": b["user_ms"] - a["user_ms"],
        "sys_ms": b["sys_ms"] - a["sys_ms"],
        "cpu_ms": b["cpu_ms"] - a["cpu_ms"],
        "disk_read": b["disk_read"] - a["disk_read"],
        "disk_write": b["disk_write"] - a["disk_write"],
        "logical_write": b["logical_write"] - a["logical_write"],
        "wakeups": b["wakeups"] - a["wakeups"],
        "phys_mb": b["phys_mb"],
        "rss_mb": b["rss_mb"],
    }

# --- Counting TCP proxy ---

class CountingProxy:
    """Forwards 127.0.0.1:listen_port -> 127.0.0.1:target_port and counts exact bytes."""

    def __init__(self, listen_port: int, target_port: int):
        self.listen_port = listen_port
        self.target_port = target_port
        self.lock = threading.Lock()
        self.bytes_in = 0   # client -> hub
        self.bytes_out = 0  # hub -> client
        self.stop_event = threading.Event()
        self.sockets = []
        self.srvs = []
        for family, addr in [(socket.AF_INET, ("127.0.0.1", listen_port)), (socket.AF_INET6, ("::1", listen_port))]:
            try:
                srv = socket.socket(family, socket.SOCK_STREAM)
                srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                if family == socket.AF_INET6:
                    srv.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
                srv.bind(addr)
                srv.listen(256)
                srv.settimeout(0.2)
                self.srvs.append(srv)
                threading.Thread(target=self._accept_loop, args=(srv,), daemon=True).start()
            except OSError:
                if family == socket.AF_INET:
                    raise

    def counts(self) -> tuple[int, int]:
        with self.lock:
            return (self.bytes_in, self.bytes_out)

    def _accept_loop(self, srv: socket.socket):
        while not self.stop_event.is_set():
            try:
                client, _ = srv.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            try:
                client.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                upstream = socket.create_connection(("127.0.0.1", self.target_port), timeout=10)
                upstream.settimeout(None)
                upstream.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            except OSError:
                client.close()
                continue
            with self.lock:
                self.sockets.extend([client, upstream])
            threading.Thread(target=self._pipe, args=(client, upstream, True), daemon=True).start()
            threading.Thread(target=self._pipe, args=(upstream, client, False), daemon=True).start()

    def _pipe(self, src: socket.socket, dst: socket.socket, is_in: bool):
        buf = bytearray(65536)
        try:
            while not self.stop_event.is_set():
                n = src.recv_into(buf)
                if n <= 0:
                    break
                dst.sendall(memoryview(buf)[:n])
                with self.lock:
                    if is_in:
                        self.bytes_in += n
                    else:
                        self.bytes_out += n
        except OSError:
            pass
        finally:
            for s in (src, dst):
                try:
                    s.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                try:
                    s.close()
                except OSError:
                    pass

    def close(self):
        self.stop_event.set()
        for srv in self.srvs:
            try:
                srv.close()
            except OSError:
                pass
        with self.lock:
            for s in self.sockets:
                try:
                    s.close()
                except OSError:
                    pass
            self.sockets.clear()

# --- SSE browser client ---

class BrowserTab:
    """Holds one GET page + live SSE stream open through the proxy, like a real browser tab."""

    def __init__(self, port: int, token: str, path: str, place: str):
        self.port = port
        self.token = token
        self.path = path
        self.place = place
        self.cookie = f"knujia={hashlib.sha256(token.encode()).hexdigest()}"
        self.stop_event = threading.Event()
        self.sock = None
        self.events = 0
        self.bytes_rx = 0
        self.thread = None

    def fetch_page(self) -> str:
        s = socket.create_connection(("127.0.0.1", self.port), timeout=15)
        try:
            req = (
                f"GET {self.path} HTTP/1.1\r\n"
                f"Host: localhost:{self.port}\r\n"
                f"Cookie: {self.cookie}\r\n"
                f"Connection: close\r\n\r\n"
            )
            s.sendall(req.encode())
            chunks = []
            while True:
                data = s.recv(65536)
                if not data:
                    break
                chunks.append(data)
            resp = b"".join(chunks).decode("utf-8", errors="replace")
            head = resp.split("\r\n", 1)[0]
            if " 200 " not in head:
                raise RuntimeError(f"GET {self.path} -> {head}")
            return resp
        finally:
            s.close()

    def open_live(self, owner: str):
        since = int(time.time() * 1000) - 60_000
        q = urllib.parse.urlencode({"place": self.place, "since": since})
        live_path = f"/{owner}/knujia/live?{q}"
        self.sock = socket.create_connection(("127.0.0.1", self.port), timeout=15)
        self.sock.settimeout(5.0)
        req = (
            f"GET {live_path} HTTP/1.1\r\n"
            f"Host: localhost:{self.port}\r\n"
            f"Cookie: {self.cookie}\r\n"
            f"Accept: text/event-stream\r\n\r\n"
        )
        self.sock.sendall(req.encode())
        # Verify 200 OK headers right away.
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError(f"SSE {live_path} closed before headers")
            buf += chunk
        head_line = buf.split(b"\r\n", 1)[0].decode(errors="replace")
        if " 200 " not in head_line:
            raise RuntimeError(f"GET {live_path} -> {head_line}")
        rest = buf.split(b"\r\n\r\n", 1)[1]
        self.bytes_rx += len(buf)
        self.events += rest.count(b"\n\n")
        self.sock.settimeout(0.5)
        self.thread = threading.Thread(target=self._read_loop, daemon=True)
        self.thread.start()

    def _read_loop(self):
        while not self.stop_event.is_set():
            try:
                data = self.sock.recv(65536)
                if not data:
                    print(f"[sse] {self.path} closed by server (events={self.events}, rx={self.bytes_rx})", file=sys.stderr)
                    break
                self.bytes_rx += len(data)
                self.events += data.count(b"\n\n")
            except socket.timeout:
                continue
            except OSError as e:
                if not self.stop_event.is_set():
                    print(f"[sse] {self.path} err: {e}", file=sys.stderr)
                break

    def close(self):
        self.stop_event.set()
        if self.sock:
            try:
                self.sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                self.sock.close()
            except OSError:
                pass
        if self.thread:
            self.thread.join(timeout=2)

# --- Helpers ---

def free_port(avoid: set[int]) -> int:
    for _ in range(100):
        p = random.randint(18000, 28000)
        if p in avoid or p == 7420:
            continue
        try:
            with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
                s.bind(("127.0.0.1", p))
                return p
        except OSError:
            continue
    raise RuntimeError("no free port")

def clean_env(knujia_home: Path, user_home: Path, session: str | None = None) -> dict:
    env = {
        "PATH": "/usr/bin:/bin",
        "KNUJIA_HOME": str(knujia_home),
        "HOME": str(user_home),
        "USER": "owner",
        "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
    }
    if session:
        env["CLAUDECODE"] = "1"
        env["CLAUDE_CODE_SESSION_ID"] = session
    return env

def run_kn(bin_path: Path, cwd: Path, knujia_home: Path, user_home: Path, args: list[str],
           stdin_text: str | None = None, session: str | None = None, check: bool = True) -> subprocess.CompletedProcess:
    proc = subprocess.run(
        [str(bin_path)] + args,
        cwd=str(cwd),
        env=clean_env(knujia_home, user_home, session),
        input=stdin_text.encode() if stdin_text is not None else None,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"knujia {args} failed (rc={proc.returncode}):\n"
            f"stdout: {proc.stdout.decode(errors='replace')}\n"
            f"stderr: {proc.stderr.decode(errors='replace')}"
        )
    return proc

def pick_agents(db_path: Path, count: int) -> list[tuple[str, str, str]]:
    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    try:
        rows = conn.execute(
            "SELECT a.name, a.session, a.model FROM agents a "
            "JOIN workspaces w ON w.id = a.workspace "
            "WHERE NOT a.person AND w.state = 'active' AND w.review IS NULL "
            "ORDER BY a.seen DESC LIMIT ?",
            (count,),
        ).fetchall()
    finally:
        conn.close()
    agents = [(name, sess or f"sess-{name}", model or "claude-opus-5-6") for name, sess, model in rows]
    idx = 1
    while len(agents) < count:
        name = f"bench-{idx:02d}"
        if all(a[0] != name for a in agents):
            agents.append((name, f"sess-{name}", "claude-opus-5-6"))
        idx += 1
    return agents

def prepare_db(src_db: Path, dst_db: Path):
    dst_db.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src_db, dst_db)
    conn = sqlite3.connect(str(dst_db))
    try:
        # Replace real cargo test check with `true` and no remote mirror.
        policy = json.dumps({"checks": [{"name": "rust", "run": "true", "timeout_s": 60}], "approvals": 0})
        conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES ('policy', ?)", (policy,))
        conn.commit()
    finally:
        conn.close()

def wait_submissions_idle(db_path: Path, timeout_s: float = 15.0):
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
        try:
            row = conn.execute("SELECT count(*) FROM submissions WHERE state = 'open'").fetchone()
            if row and row[0] == 0:
                return
        finally:
            conn.close()
        time.sleep(0.05)

def mutate_file(path: Path, tag: str):
    text = path.read_text(errors="replace")
    marker = "// bench-tick:"
    lines = text.splitlines()
    if lines and lines[-1].startswith(marker):
        lines[-1] = f"{marker} {tag}"
    else:
        lines.append(f"{marker} {tag}")
    path.write_text("\n".join(lines) + "\n")

def main():
    ap = argparse.ArgumentParser(description="Measure Knujia hub CPU, disk I/O, and network I/O.")
    ap.add_argument("--bin", required=True, help="Path to knujia binary")
    ap.add_argument("--db", required=True, help="Path to backup copy of knujia.db")
    ap.add_argument("--agents", type=int, default=22, help="Number of agents (default 22)")
    ap.add_argument("--idle-secs", type=float, default=15.0, help="Idle measurement seconds (default 15)")
    ap.add_argument("--run-secs", type=float, default=30.0, help="Combined workload seconds (default 30)")
    ap.add_argument("--per-kind", type=int, default=20, help="Calls per kind in breakdown (default 20)")
    ap.add_argument("--skip-breakdown", action="store_true", help="Skip per-kind breakdown")
    ap.add_argument("--sample", help="Write /usr/bin/sample output of hub during combined run to this path")
    ap.add_argument("--keep", action="store_true", help="Keep temporary workspace")
    args = ap.parse_args()

    bin_path = Path(args.bin).resolve()
    src_db = Path(args.db).resolve()
    assert bin_path.exists(), f"missing binary: {bin_path}"
    assert src_db.exists(), f"missing db: {src_db}"

    root = Path(tempfile.mkdtemp(prefix="knujia-load-"))
    knujia_home = root / "home"
    user_home = root / "user_home"
    project_dir = root / "project"
    knujia_home.mkdir()
    user_home.mkdir()
    project_dir.mkdir()

    hub_proc = None
    proxy = None
    tabs = []
    try:
        db_dst = knujia_home / "hub/projects/knujia.db"
        prepare_db(src_db, db_dst)
        # Prevent once-a-day care() backup (182 MB VACUUM INTO) from firing at t=60s mid-benchmark.
        backup_stub = knujia_home / "hub/backups/projects/knujia.db"
        backup_stub.parent.mkdir(parents=True, exist_ok=True)
        backup_stub.write_bytes(b"")
        agents = pick_agents(db_dst, args.agents)

        hub_port = free_port(set())
        proxy_port = free_port({hub_port})
        hub_addr = f"http://127.0.0.1:{hub_port}"
        proxy_addr = f"http://localhost:{proxy_port}"

        # Start hub (with its own KNUJIA_HOME, HOME, and port).
        hub_log = open(root / "hub.log", "wb")
        hub_proc = subprocess.Popen(
            [str(bin_path), "serve", "--port", str(hub_port)],
            cwd=str(root),
            env=clean_env(knujia_home, user_home),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=hub_log,
        )
        line = hub_proc.stdout.readline().decode(errors="replace").strip()
        if not line.startswith("The hub is at "):
            raise RuntimeError(f"hub failed to start: {line}")
        hub_pid = hub_proc.pid

        proxy = CountingProxy(proxy_port, hub_port)

        # Authenticate against proxy_addr so keeper/clients route /api/p/... through CountingProxy.
        code_out = run_kn(bin_path, root, knujia_home, user_home, ["login"]).stdout.decode()
        code = None
        for l in code_out.splitlines():
            if l.startswith("the code it asks for: "):
                code = l.split(": ", 1)[1].strip()
        assert code, f"no login code in: {code_out}"
        run_kn(bin_path, root, knujia_home, user_home, ["login", f"http://127.0.0.1:{proxy_port}"], stdin_text=code + "\n")
        run_kn(bin_path, project_dir, knujia_home, user_home, ["init", "knujia", "--hub", proxy_addr])

        # Load person token & owner username for browser tabs.
        creds = json.loads((knujia_home / "credentials.json").read_text())
        person_token = creds.get(proxy_addr) or creds.get(hub_addr)
        assert person_token, f"no token in {creds}"
        hconn = sqlite3.connect(f"file:{knujia_home / 'hub/hub.db'}?mode=ro", uri=True)
        try:
            owner = hconn.execute("SELECT name FROM people ORDER BY at, name LIMIT 1").fetchone()[0]
        finally:
            hconn.close()

        # Create 22 agent directories.
        t_setup = time.monotonic()
        sessions_map = {}
        agent_dirs = []
        for idx, (name, sess, model) in enumerate(agents):
            # If the agent has no active workspace, start a task; otherwise resume existing.
            res = run_kn(
                bin_path, project_dir, knujia_home, user_home,
                ["start", "--as", name, "--model", model],
                session=sess, check=False,
            )
            if res.returncode != 0:
                run_kn(
                    bin_path, project_dir, knujia_home, user_home,
                    ["start", f"Bench work {idx}", "--as", name, "--model", model],
                    session=sess,
                )
            adir = project_dir / ".knujia/agents" / name
            assert adir.exists(), f"missing agent dir {adir}"
            sessions_map[sess] = name
            agent_dirs.append((name, sess, model, adir))
        (project_dir / ".knujia/sessions.json").write_text(json.dumps(sessions_map))

        # Pick real .rs files in the repo for reads, edits, and landings.
        rs_files = sorted(
            str(p.relative_to(project_dir))
            for p in project_dir.rglob("*.rs")
            if ".knujia" not in p.parts and "target" not in p.parts
        )
        assert len(rs_files) >= 30, f"expected >= 30 .rs files, found {len(rs_files)}"

        # Let keeper attach watches, FTS catch up, and any queued submission settle.
        time.sleep(3.5)
        u_boot = rusage(hub_pid)
        print(f"=== Knujia Hub Load Benchmark ({len(agent_dirs)} agents, pid={hub_pid}) ===")
        print(f"setup: {time.monotonic() - t_setup:.1f}s | initial phys: {u_boot['phys_mb']:.1f} MB | rss: {u_boot['rss_mb']:.1f} MB\n")

        # --- 1. IDLE measurement ---
        if args.idle_secs > 0:
            u0 = rusage(hub_pid)
            n0 = proxy.counts()
            t0 = time.monotonic()
            time.sleep(args.idle_secs)
            dt = time.monotonic() - t0
            u1 = rusage(hub_pid)
            n1 = proxy.counts()
            d = rusage_delta(u0, u1)
            scale = 60.0 / dt
            print(f"--- IDLE ({dt:.1f}s, {len(agent_dirs)} dirs watched, 0 agents active, 0 browsers) ---")
            print(
                f"  CPU: {d['cpu_ms']*scale:7.1f} ms/min (user {d['user_ms']*scale:.1f}, sys {d['sys_ms']*scale:.1f}) | "
                f"disk R: {d['disk_read']*scale/1024:6.1f} KB/min | "
                f"disk W: {d['disk_write']*scale/1024:6.1f} KB/min | "
                f"logical W: {d['logical_write']*scale/1024:6.1f} KB/min | "
                f"net: {(n1[0]-n0[0]+n1[1]-n0[1])*scale/1024:5.1f} KB/min | "
                f"wakeups: {d['wakeups']*scale:.0f}/min\n"
            )

        # --- 2. Per-kind-of-call breakdown ---
        if not args.skip_breakdown and args.per_kind > 0:
            print(f"--- PER KIND OF CALL (n={args.per_kind}, land=5, hub process CPU delta) ---")
            print(f"{'Kind':<28} {'n':>4} {'CPU ms/call':>12} {'DiskR KB':>9} {'LogW KB':>9} {'Net KB':>8} {'Rate/m':>7} {'ms/min':>8}")
            a0_name, a0_sess, a0_model, a0_dir = agent_dirs[0]
            read_target = a0_dir / rs_files[0]
            edit_target = a0_dir / rs_files[1]
            land_target = a0_dir / rs_files[2]

            def hook_payload(event_name, tool_name, tool_input, tool_resp=None):
                obj = {
                    "hook_event_name": event_name,
                    "session_id": a0_sess,
                    "cwd": str(a0_dir),
                    "model": a0_model,
                    "tool_name": tool_name,
                    "tool_input": tool_input,
                }
                if tool_resp is not None:
                    obj["tool_response"] = tool_resp
                return json.dumps(obj)

            p_pre_edit = hook_payload("PreToolUse", "Edit", {"file_path": str(edit_target), "old_string": "a", "new_string": "b"})
            p_post_read = hook_payload("PostToolUse", "Read", {"file_path": str(read_target)}, {"type": "text", "file": {"startLine": 1, "numLines": 40, "totalLines": 100}})
            p_post_edit = hook_payload("PostToolUse", "Edit", {"file_path": str(edit_target)})
            p_post_bash = hook_payload("PostToolUse", "Bash", {"command": "echo ok"})
            p_stop = json.dumps({"hook_event_name": "Stop", "session_id": a0_sess, "cwd": str(a0_dir), "model": a0_model, "stop_hook_active": False})

            tab_today = BrowserTab(proxy_port, person_token, f"/{owner}/knujia", "")
            tab_chat = BrowserTab(proxy_port, person_token, f"/{owner}/knujia/chat", "chat")

            # Ensure last agent is up to date on trunk so `land` succeeds cleanly.
            a_land_name, a_land_sess, a_land_model, land_dir = agent_dirs[-1]
            run_kn(bin_path, land_dir, knujia_home, user_home, ["save"], session=a_land_sess, check=False)
            land_target = land_dir / rs_files[2]

            cases = [
                ("hook PreToolUse (Edit)", args.per_kind, 120, lambda i: run_kn(bin_path, a0_dir, knujia_home, user_home, ["hook"], stdin_text=p_pre_edit, session=a0_sess)),
                ("hook PostToolUse (Read)", args.per_kind, 60, lambda i: run_kn(bin_path, a0_dir, knujia_home, user_home, ["hook"], stdin_text=p_post_read, session=a0_sess)),
                ("hook PostToolUse (Edit)", args.per_kind, 20, lambda i: (mutate_file(edit_target, f"pe-{i}"), run_kn(bin_path, a0_dir, knujia_home, user_home, ["hook"], stdin_text=p_post_edit, session=a0_sess))),
                ("hook PostToolUse (Bash)", args.per_kind, 40, lambda i: run_kn(bin_path, a0_dir, knujia_home, user_home, ["hook"], stdin_text=p_post_bash, session=a0_sess)),
                ("hook Stop (End)", args.per_kind, 12, lambda i: run_kn(bin_path, a0_dir, knujia_home, user_home, ["hook"], stdin_text=p_stop, session=a0_sess)),
                ("save (clean)", args.per_kind, 3, lambda i: run_kn(bin_path, a0_dir, knujia_home, user_home, ["save"], session=a0_sess)),
                ("save (1 file edited)", args.per_kind, 5, lambda i: (mutate_file(edit_target, f"sv-{i}"), run_kn(bin_path, a0_dir, knujia_home, user_home, ["save"], session=a0_sess))),
                ("show (glance)", args.per_kind, 6, lambda i: run_kn(bin_path, a0_dir, knujia_home, user_home, ["show"], session=a0_sess)),
                ("show (symbol)", args.per_kind, 6, lambda i: run_kn(bin_path, a0_dir, knujia_home, user_home, ["show", "Server"], session=a0_sess)),
                ("say", args.per_kind, 1, lambda i: run_kn(bin_path, a0_dir, knujia_home, user_home, ["say", f"bench ping {i}"], session=a0_sess)),
                ("land (1 file, check=true)", 5, 1, lambda i: (mutate_file(land_target, f"land-{i}"), run_kn(bin_path, land_dir, knujia_home, user_home, ["land", f"Bench land {i}", "Measuring hub cost", "--more"], session=a_land_sess), wait_submissions_idle(db_dst))),
                ("browser Today (GET)", args.per_kind, 60, lambda i: tab_today.fetch_page()),
                ("browser Chat (GET)", args.per_kind, 60, lambda i: tab_chat.fetch_page()),
            ]

            proj_sum = 0.0
            for label, n, rate, fn in cases:
                # 1 warmup
                fn(0)
                u0 = rusage(hub_pid)
                n0 = proxy.counts()
                for i in range(1, n + 1):
                    fn(i)
                u1 = rusage(hub_pid)
                n1 = proxy.counts()
                d = rusage_delta(u0, u1)
                cpu_per = d["cpu_ms"] / n
                dr_per = d["disk_read"] / n / 1024
                lw_per = d["logical_write"] / n / 1024
                net_per = ((n1[0] - n0[0]) + (n1[1] - n0[1])) / n / 1024
                proj = cpu_per * rate
                proj_sum += proj
                print(f"{label:<28} {n:>4} {cpu_per:>12.2f} {dr_per:>9.1f} {lw_per:>9.1f} {net_per:>8.1f} {rate:>7} {proj:>8.1f}")
            print(f"{'Projected sum (without idle)':<28} {'':>4} {'':>12} {'':>9} {'':>9} {'':>8} {'':>7} {proj_sum:>8.1f}\n")

        # --- 3. Combined 22-agent realistic workload ---
        tab_today = BrowserTab(proxy_port, person_token, f"/{owner}/knujia", "")
        tab_chat = BrowserTab(proxy_port, person_token, f"/{owner}/knujia/chat", "chat")
        tab_today.fetch_page()
        tab_chat.fetch_page()
        tab_today.open_live(owner)
        tab_chat.open_live(owner)
        tabs = [tab_today, tab_chat]
        time.sleep(0.5)

        stop_work = threading.Event()
        counts = {
            "pre_hook": 0, "post_read": 0, "post_edit": 0, "post_bash": 0,
            "stop_hook": 0, "save": 0, "show": 0, "say": 0, "land": 0, "errors": 0,
        }
        counts_lock = threading.Lock()

        # Assign each agent a primary file that exists in its own dir (plus 4 pairs sharing a file to trigger near.rs).
        common_rs = [f for f in rs_files if all((adir / f).is_file() for _, _, _, adir in agent_dirs)]
        pool_rs = common_rs if len(common_rs) >= 30 else rs_files
        agent_files = []
        for idx, (_, _, _, adir) in enumerate(agent_dirs):
            if idx < 8:
                f_edit = pool_rs[10 + (idx // 2)]
            else:
                f_edit = pool_rs[14 + (idx % (len(pool_rs) - 14))]
            if not (adir / f_edit).is_file():
                f_edit = next(f for f in rs_files if (adir / f).is_file())
            f_read = pool_rs[(idx * 3) % len(pool_rs)]
            if not (adir / f_read).is_file():
                f_read = f_edit
            agent_files.append((f_edit, f_read))

        def bump(key):
            with counts_lock:
                counts[key] += 1

        # Build scheduled event stream across 22 agents at realistic per-minute rates:
        # Per minute total across 22 agents:
        #   120 PreToolUse, 60 PostToolUse(Read), 20 PostToolUse(Edit), 40 PostToolUse(Bash),
        #   12 Stop, 6 save, 12 show, 2 say, 1 land.
        schedule_per_min = (
            [("pre_hook", i % len(agent_dirs)) for i in range(120)]
            + [("post_read", i % len(agent_dirs)) for i in range(60)]
            + [("post_edit", i % len(agent_dirs)) for i in range(20)]
            + [("post_bash", i % len(agent_dirs)) for i in range(40)]
            + [("stop_hook", i % len(agent_dirs)) for i in range(12)]
            + [("save", i % len(agent_dirs)) for i in range(6)]
            + [("show", i % len(agent_dirs)) for i in range(12)]
            + [("say", i % len(agent_dirs)) for i in range(2)]
            + [("land", len(agent_dirs) - 1) for _ in range(2)]
        )
        rng = random.Random(42)
        rng.shuffle(schedule_per_min)
        # Per-agent lock so one agent doesn't race with itself on its own files.
        agent_locks = [threading.Lock() for _ in agent_dirs]
        seq = [0]

        def do_op(kind: str, idx: int):
            name, sess, model, adir = agent_dirs[idx]
            f_edit, f_read = agent_files[idx]
            with agent_locks[idx]:
                seq[0] += 1
                n = seq[0]
                try:
                    if kind == "pre_hook":
                        p = json.dumps({
                            "hook_event_name": "PreToolUse", "session_id": sess, "cwd": str(adir),
                            "model": model, "tool_name": "Edit",
                            "tool_input": {"file_path": str(adir / f_edit), "old_string": "fn", "new_string": "fn"},
                        })
                        run_kn(bin_path, adir, knujia_home, user_home, ["hook"], stdin_text=p, session=sess)
                    elif kind == "post_read":
                        p = json.dumps({
                            "hook_event_name": "PostToolUse", "session_id": sess, "cwd": str(adir),
                            "model": model, "tool_name": "Read",
                            "tool_input": {"file_path": str(adir / f_read)},
                            "tool_response": {"type": "text", "file": {"startLine": 1, "numLines": 40, "totalLines": 100}},
                        })
                        run_kn(bin_path, adir, knujia_home, user_home, ["hook"], stdin_text=p, session=sess)
                    elif kind == "post_edit":
                        mutate_file(adir / f_edit, f"edit-{idx}-{n}")
                        p = json.dumps({
                            "hook_event_name": "PostToolUse", "session_id": sess, "cwd": str(adir),
                            "model": model, "tool_name": "Edit",
                            "tool_input": {"file_path": str(adir / f_edit)},
                        })
                        run_kn(bin_path, adir, knujia_home, user_home, ["hook"], stdin_text=p, session=sess)
                    elif kind == "post_bash":
                        p = json.dumps({
                            "hook_event_name": "PostToolUse", "session_id": sess, "cwd": str(adir),
                            "model": model, "tool_name": "Bash",
                            "tool_input": {"command": "echo ok"},
                        })
                        run_kn(bin_path, adir, knujia_home, user_home, ["hook"], stdin_text=p, session=sess)
                    elif kind == "stop_hook":
                        p = json.dumps({
                            "hook_event_name": "Stop", "session_id": sess, "cwd": str(adir),
                            "model": model, "stop_hook_active": False,
                        })
                        run_kn(bin_path, adir, knujia_home, user_home, ["hook"], stdin_text=p, session=sess)
                    elif kind == "save":
                        if n % 2 == 0:
                            mutate_file(adir / f_edit, f"save-{idx}-{n}")
                        run_kn(bin_path, adir, knujia_home, user_home, ["save"], session=sess)
                    elif kind == "show":
                        cmd = ["show"] if n % 2 == 0 else ["show", "Server"]
                        run_kn(bin_path, adir, knujia_home, user_home, cmd, session=sess)
                    elif kind == "say":
                        run_kn(bin_path, adir, knujia_home, user_home, ["say", f"status update {n}"], session=sess)
                    elif kind == "land":
                        mutate_file(adir / f_edit, f"land-{idx}-{n}")
                        run_kn(bin_path, adir, knujia_home, user_home, ["land", f"Combined land {n}", "Workload run", "--more"], session=sess, check=False)
                    bump(kind)
                except Exception as e:
                    bump("errors")
                    print(f"[warn] {kind} ({name}): {e}", file=sys.stderr)

        sample_proc = None
        u0 = rusage(hub_pid)
        n0 = proxy.counts()
        t0 = time.monotonic()

        if args.sample:
            sample_secs = max(5, int(args.run_secs * 0.6))
            sample_proc = subprocess.Popen(
                ["/usr/bin/sample", str(hub_pid), str(sample_secs), "-file", args.sample],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )

        interval = 60.0 / len(schedule_per_min)
        with ThreadPoolExecutor(max_workers=12) as pool:
            futs = []
            step = 0
            while True:
                now = time.monotonic()
                elapsed = now - t0
                if elapsed >= args.run_secs:
                    break
                kind, idx = schedule_per_min[step % len(schedule_per_min)]
                futs.append(pool.submit(do_op, kind, idx))
                step += 1
                target = t0 + step * interval
                sleep_for = target - time.monotonic()
                if sleep_for > 0:
                    time.sleep(min(sleep_for, max(0.0, args.run_secs - (time.monotonic() - t0))))
            for f in futs:
                f.result()

        if sample_proc is not None:
            sample_proc.wait(timeout=30)

        dt = time.monotonic() - t0
        u1 = rusage(hub_pid)
        n1 = proxy.counts()
        d = rusage_delta(u0, u1)
        scale = 60.0 / dt
        hr = 3600.0 / dt
        net_in = n1[0] - n0[0]
        net_out = n1[1] - n0[1]

        print(f"--- COMBINED WORKLOAD ({dt:.1f}s, {len(agent_dirs)} agents + keeper + 2 browser SSE tabs) ---")
        print(f"  ops: {counts}")
        print(f"  SSE events received: today={tab_today.events} ({tab_today.bytes_rx/1024:.1f} KB), chat={tab_chat.events} ({tab_chat.bytes_rx/1024:.1f} KB)")
        print(f"  Hub CPU:        {d['cpu_ms']*scale/1000.0:6.3f} s/min  (user {d['user_ms']*scale/1000.0:.3f}s, sys {d['sys_ms']*scale/1000.0:.3f}s)  [{d['cpu_ms']*scale:.1f} ms/min]")
        print(f"  Disk read:      {d['disk_read']*scale/1024.0:7.1f} KB/min  ({d['disk_read']*hr/(1024*1024):6.1f} MB/hr)")
        print(f"  Disk write:     {d['disk_write']*scale/1024.0:7.1f} KB/min  ({d['disk_write']*hr/(1024*1024):6.1f} MB/hr)")
        print(f"  Logical write:  {d['logical_write']*scale/1024.0:7.1f} KB/min  ({d['logical_write']*hr/(1024*1024):6.1f} MB/hr)")
        print(f"  Net received:   {net_in*scale/1024.0:7.1f} KB/min  ({net_in*hr/(1024*1024):6.1f} MB/hr)")
        print(f"  Net sent:       {net_out*scale/1024.0:7.1f} KB/min  ({net_out*hr/(1024*1024):6.1f} MB/hr)")
        print(f"  Hub memory:     phys {d['phys_mb']:.1f} MB | rss {d['rss_mb']:.1f} MB | wakeups {d['wakeups']*scale:.0f}/min")
        if args.sample:
            print(f"  Sample saved:   {args.sample}")

    finally:
        for t in tabs:
            t.close()
        if proxy is not None:
            proxy.close()
        if hub_proc is not None:
            try:
                run_kn(bin_path, root, knujia_home, user_home, ["stop"], check=False)
                hub_proc.wait(timeout=10)
            except Exception:
                try:
                    hub_proc.terminate()
                    hub_proc.wait(timeout=5)
                except Exception:
                    try:
                        hub_proc.kill()
                        hub_proc.wait(timeout=5)
                    except Exception:
                        pass
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)
        else:
            print(f"kept temp dir: {root}")

if __name__ == "__main__":
    main()
