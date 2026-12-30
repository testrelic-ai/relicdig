# SPDX-License-Identifier: MIT
# Copyright (c) 2026 TestRelic AI and RelicDig contributors
"""The agent's control API, served from one daemon thread.

Every request must carry ``x-relicdig-token``. Requests are handled one at a
time, so all coverage data is read and erased from this one thread.

- ``GET /health``: liveness, with the process ID and coverage.py's core.
- ``POST /reset``: forget everything measured so far.
- ``GET /snapshot``: ``{"<abs path>": {"executed": [...], "executable": [...], "positions": [...]}}``
  for every file under the backend root that ran since the last reset.

Reset does not stop and restart coverage.py: called from this thread, a
restart would stop measuring every other thread under the C and Python
tracers. It moves what the tracers collected into the data (``get_data``),
erases it, and re-arms ``sys.monitoring`` line events, which the
``sys.monitoring`` core switches off after a line's first run.
"""

import hmac
import json
import os
import platform
import socket
import socketserver
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

from . import positions


class Agent:
    def __init__(self, cov, token):
        self.cov = cov
        self.token = token.encode("utf-8")
        self.lock = threading.Lock()
        self.statements = {}

    def health(self):
        core = None
        try:
            core = self.cov._collector.tracer_name()
        except Exception:
            pass
        try:
            import coverage

            version = coverage.__version__
        except Exception:
            version = None
        return {
            "ok": True,
            "pid": os.getpid(),
            "python": platform.python_version(),
            "coverage": version,
            "core": core,
        }

    def reset(self):
        with self.lock:
            self.cov.get_data().erase()
            positions.reset()
            monitoring = getattr(sys, "monitoring", None)
            if monitoring is not None:
                monitoring.restart_events()

    def snapshot(self):
        with self.lock:
            data = self.cov.get_data()
            out = {}
            for path in sorted(data.measured_files()):
                lines = data.lines(path)
                if not lines:
                    continue
                out[path] = {
                    "executed": sorted(lines),
                    "positions": positions.snapshot(path),
                    "executable": self._statements(path),
                }
            return out

    def _statements(self, path):
        """Executable lines of a file, cached until the file changes."""
        try:
            st = os.stat(path)
            key = (st.st_mtime_ns, st.st_size)
        except OSError:
            key = None
        cached = self.statements.get(path)
        if cached is not None and cached[0] == key:
            return cached[1]
        try:
            statements = sorted(self.cov.analysis2(path)[1])
        except Exception:
            statements = []
        self.statements[path] = (key, statements)
        return statements


class _Server(HTTPServer):
    # On Windows SO_REUSEADDR would let a second process bind the same port.
    allow_reuse_address = os.name != "nt"

    def server_bind(self):
        exclusive = getattr(socket, "SO_EXCLUSIVEADDRUSE", None)
        if exclusive is not None:
            self.socket.setsockopt(socket.SOL_SOCKET, exclusive, 1)
        # HTTPServer.server_bind would also look up the host's name, which
        # can take seconds when reverse DNS is slow.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


class _Handler(BaseHTTPRequestHandler):
    server_version = "RelicDigAgent"

    def log_message(self, format, *args):  # keep the app's log clean
        pass

    def _send(self, code, body):
        data = json.dumps(body).encode("utf-8")
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _authorized(self):
        given = (self.headers.get("x-relicdig-token") or "").encode("utf-8")
        return hmac.compare_digest(given, self.server.agent.token)

    def _route(self, method):
        length = int(self.headers.get("content-length") or 0)
        if length:
            self.rfile.read(length)
        if not self._authorized():
            self._send(401, {"error": "missing or wrong x-relicdig-token"})
            return
        agent = self.server.agent
        try:
            if method == "GET" and self.path == "/health":
                self._send(200, agent.health())
            elif method == "GET" and self.path == "/snapshot":
                self._send(200, agent.snapshot())
            elif method == "POST" and self.path == "/reset":
                agent.reset()
                self._send(200, {"ok": True})
            else:
                self._send(404, {"error": "no such endpoint"})
        except Exception as err:
            self._send(500, {"error": repr(err)})

    def do_GET(self):
        self._route("GET")

    def do_POST(self):
        self._route("POST")


def start(cov, host, port, token):
    """Listen on host:port and serve from a daemon thread; raises OSError."""
    server_class = _Server
    if ":" in host:
        server_class = type("_Server6", (_Server,), {"address_family": socket.AF_INET6})
    server = server_class((host, port), _Handler)
    server.agent = Agent(cov, token)
    thread = threading.Thread(target=server.serve_forever, name="relicdig-agent")
    thread.daemon = True
    thread.start()
    return server
