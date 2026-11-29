"""A minimal LSP client over stdio, for spike S1 (#8). Standard library only.

It spawns a server, frames JSON-RPC with Content-Length headers, answers the
server's own requests with harmless defaults, keeps the latest diagnostics per
URI, and measures the server's resident memory (the whole process tree).
"""

from __future__ import annotations

import json
import os
import subprocess
import threading
import time
from pathlib import Path
from urllib.parse import quote, unquote, urlparse


def path_to_uri(path: str | Path) -> str:
    return "file://" + quote(str(Path(path).resolve()))


def uri_to_path(uri: str) -> str:
    parsed = urlparse(uri)
    if parsed.scheme != "file":
        return uri
    return unquote(parsed.path)


def tree_rss_kb(pid: int) -> int:
    """Resident set size of a process and all its descendants, in KiB."""
    children: dict[int, list[int]] = {}
    rss: dict[int, int] = {}
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        try:
            with open(f"/proc/{entry}/stat") as f:
                fields = f.read().rsplit(")", 1)[1].split()
            ppid = int(fields[1])
            with open(f"/proc/{entry}/status") as f:
                for line in f:
                    if line.startswith("VmRSS:"):
                        rss[int(entry)] = int(line.split()[1])
                        break
            children.setdefault(ppid, []).append(int(entry))
        except (OSError, IndexError, ValueError):
            continue
    total, stack = 0, [pid]
    while stack:
        p = stack.pop()
        total += rss.get(p, 0)
        stack.extend(children.get(p, []))
    return total


class LspError(Exception):
    pass


class Client:
    def __init__(self, name: str, cmd: list[str], cwd: str, env: dict[str, str] | None, log_path: str):
        self.name = name
        self.cmd = cmd
        self.cwd = cwd
        self.env = env
        self.log_path = log_path
        self._next_id = 0
        self._pending: dict[int, dict] = {}
        self._lock = threading.Lock()
        self._write_lock = threading.Lock()
        self.diagnostics: dict[str, list] = {}
        self.diag_times: dict[str, float] = {}
        self.notifications: list[tuple[float, str, dict]] = []
        self.server_capabilities: dict = {}
        self.workspace_folders: list[dict] = []
        self.settings: dict = {}
        self.peak_rss_kb = 0
        self._stop = threading.Event()
        self.started_at = 0.0

    # -- process -----------------------------------------------------------------

    def start(self) -> None:
        self._log = open(self.log_path, "w", buffering=1)
        self.started_at = time.monotonic()
        self.proc = subprocess.Popen(
            self.cmd,
            cwd=self.cwd,
            env=self.env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self._log,
        )
        threading.Thread(target=self._read_loop, daemon=True).start()
        threading.Thread(target=self._sample_rss, daemon=True).start()

    def rss_kb(self) -> int:
        return tree_rss_kb(self.proc.pid)

    def _sample_rss(self) -> None:
        while not self._stop.is_set() and self.proc.poll() is None:
            self.peak_rss_kb = max(self.peak_rss_kb, self.rss_kb())
            time.sleep(0.5)

    def stop(self) -> None:
        try:
            self.request("shutdown", None, timeout=20)
            self.notify("exit", None)
            self.proc.wait(timeout=20)
        except Exception:
            pass
        self._stop.set()
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait()
        self._log.close()

    # -- framing -----------------------------------------------------------------

    def _send(self, message: dict) -> None:
        body = json.dumps(message).encode()
        with self._write_lock:
            self.proc.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
            self.proc.stdin.flush()

    def _read_loop(self) -> None:
        out = self.proc.stdout
        while True:
            length = None
            while True:
                line = out.readline()
                if not line:
                    return
                line = line.strip()
                if not line:
                    break
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":")[1])
            if length is None:
                continue
            body = out.read(length)
            try:
                message = json.loads(body)
            except json.JSONDecodeError:
                continue
            self._dispatch(message)

    def _dispatch(self, msg: dict) -> None:
        if "id" in msg and "method" not in msg:
            with self._lock:
                slot = self._pending.get(msg["id"])
            if slot is not None:
                slot["msg"] = msg
                slot["event"].set()
            return
        method = msg.get("method", "")
        params = msg.get("params") or {}
        if "id" in msg:
            self._send({"jsonrpc": "2.0", "id": msg["id"], "result": self._answer(method, params)})
            return
        now = time.monotonic() - self.started_at
        if method == "textDocument/publishDiagnostics":
            self.diagnostics[params["uri"]] = params.get("diagnostics", [])
            self.diag_times[params["uri"]] = time.monotonic()
        elif method in ("window/logMessage", "$/logTrace"):
            self._log.write(f"[{now:8.2f}] log: {params.get('message', '')[:2000]}\n")
            return
        self.notifications.append((now, method, params))
        if method not in ("textDocument/publishDiagnostics",):
            self._log.write(f"[{now:8.2f}] {method}: {json.dumps(params)[:600]}\n")

    def _answer(self, method: str, params: dict):
        if method == "workspace/configuration":
            out = []
            for item in params.get("items", []):
                section = item.get("section")
                value = self.settings
                if section:
                    for part in section.split("."):
                        value = value.get(part, {}) if isinstance(value, dict) else {}
                out.append(value if value != {} else None)
            return out
        if method == "workspace/workspaceFolders":
            return self.workspace_folders
        if method == "workspace/applyEdit":
            return {"applied": False}
        return None

    # -- requests ----------------------------------------------------------------

    def request(self, method: str, params, timeout: float = 60.0):
        with self._lock:
            self._next_id += 1
            rid = self._next_id
            slot = {"event": threading.Event(), "msg": None}
            self._pending[rid] = slot
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        if not slot["event"].wait(timeout):
            with self._lock:
                self._pending.pop(rid, None)
            self._send({"jsonrpc": "2.0", "method": "$/cancelRequest", "params": {"id": rid}})
            raise TimeoutError(f"{self.name}: {method} timed out after {timeout}s")
        with self._lock:
            self._pending.pop(rid, None)
        msg = slot["msg"]
        if "error" in msg:
            raise LspError(f"{self.name}: {method}: {msg['error']}")
        return msg.get("result")

    def timed(self, method: str, params, timeout: float = 60.0):
        t = time.perf_counter()
        result = self.request(method, params, timeout)
        return result, (time.perf_counter() - t) * 1000.0

    def notify(self, method: str, params) -> None:
        self._send({"jsonrpc": "2.0", "method": method, "params": params})

    # -- documents ---------------------------------------------------------------

    def initialize(self, root: str, init_options: dict | None = None, timeout: float = 300.0) -> dict:
        root_uri = path_to_uri(root)
        self.workspace_folders = [{"uri": root_uri, "name": Path(root).name}]
        caps = {
            "workspace": {
                "workspaceFolders": True,
                "configuration": True,
                "symbol": {"dynamicRegistration": False},
                "didChangeWatchedFiles": {"dynamicRegistration": True, "relativePatternSupport": True},
                "workspaceEdit": {"documentChanges": True},
                "diagnostics": {"refreshSupport": False},
            },
            "textDocument": {
                "synchronization": {"didSave": True, "dynamicRegistration": False},
                "completion": {"completionItem": {"snippetSupport": False, "labelDetailsSupport": True}},
                "hover": {"contentFormat": ["markdown", "plaintext"]},
                "definition": {"linkSupport": True},
                "declaration": {"linkSupport": True},
                "typeDefinition": {"linkSupport": True},
                "implementation": {"linkSupport": True},
                "references": {},
                "documentSymbol": {"hierarchicalDocumentSymbolSupport": True},
                "typeHierarchy": {"dynamicRegistration": False},
                "callHierarchy": {"dynamicRegistration": False},
                "publishDiagnostics": {"relatedInformation": True},
            },
            "window": {"workDoneProgress": True},
        }
        params = {
            "processId": os.getpid(),
            "clientInfo": {"name": "coqo-s1-driver", "version": "0"},
            "rootUri": root_uri,
            "rootPath": str(root),
            "workspaceFolders": self.workspace_folders,
            "capabilities": caps,
            "initializationOptions": init_options or {},
        }
        result = self.request("initialize", params, timeout=timeout)
        self.server_capabilities = result.get("capabilities", {})
        self.notify("initialized", {})
        if self.settings:
            self.notify("workspace/didChangeConfiguration", {"settings": self.settings})
        return result

    def did_open(self, path: str, language_id: str, text: str | None = None) -> None:
        if text is None:
            text = Path(path).read_text()
        self.notify(
            "textDocument/didOpen",
            {"textDocument": {"uri": path_to_uri(path), "languageId": language_id, "version": 1, "text": text}},
        )

    def did_change(self, path: str, version: int, text: str) -> None:
        self.notify(
            "textDocument/didChange",
            {"textDocument": {"uri": path_to_uri(path), "version": version}, "contentChanges": [{"text": text}]},
        )

    def did_save(self, path: str, text: str) -> None:
        self.notify("textDocument/didSave", {"textDocument": {"uri": path_to_uri(path)}, "text": text})

    def did_change_watched(self, changes: list[tuple[str, int]]) -> None:
        self.notify(
            "workspace/didChangeWatchedFiles",
            {"changes": [{"uri": path_to_uri(p), "type": t} for p, t in changes]},
        )
