# SPDX-License-Identifier: MIT
# Copyright (c) 2026 TestRelic AI and RelicDig contributors
"""RelicDig's Python agent: per-test line coverage through coverage.py.

``sitecustomize.py`` calls :func:`install` when RELICDIG_AGENT_PORT is set:

1. coverage.py 7.4 or later must be importable; otherwise the agent prints one
   error line and ends the process with exit code 86, which RelicDig reports as
   a missing requirement.
2. coverage.py starts on RELICDIG_SOURCE (the backend root), in memory only.
3. The control API opens when the process imports an app module under
   RELICDIG_SOURCE and holds the listening socket on PORT. A reloader or process manager that
   never imports the app stays quiet, and so do the app's own child processes.
   RelicDig measures one process per backend.

Environment:

- RELICDIG_AGENT_PORT, RELICDIG_AGENT_HOST (default 127.0.0.1): where the
  control API listens.
- RELICDIG_TOKEN: every request must carry it in ``x-relicdig-token``.
- RELICDIG_SOURCE: the folder to measure.
- RELICDIG_COVERAGE_CONCURRENCY: optional, comma-separated values for
  coverage.py's ``concurrency`` option (``gevent``, ``eventlet``, ...).
"""

import errno
import os
import socket
import sys
import threading
import time
import weakref

#: Exit code when coverage.py is missing or too old.
EXIT_NEEDS_COVERAGE = 86
MIN_COVERAGE = (7, 4)

# Captured now, before any monkey-patching library replaces them.
_sleep = time.sleep

_state = {
    "cov": None,
    "root": None,
    "server": None,
    "watching": False,
}


def _needs_coverage(found):
    sys.stderr.write(
        "RelicDig agent: coverage>=7.4 is required in the backend's Python environment "
        "(%s), found %s; install it with: %s -m pip install \"coverage>=7.4\"\n"
        % (sys.executable, found, sys.executable)
    )
    sys.stderr.flush()
    os._exit(EXIT_NEEDS_COVERAGE)


def install():
    """Start coverage.py and watch for the app's code to be imported."""
    try:
        import coverage
    except ImportError:
        _needs_coverage("none")
        return
    version = tuple(getattr(coverage, "version_info", (0, 0))[:2])
    if version < MIN_COVERAGE:
        _needs_coverage(getattr(coverage, "__version__", "an unknown version"))
        return

    root = os.path.abspath(os.environ.get("RELICDIG_SOURCE") or os.getcwd())
    options = {
        "data_file": None,
        "source": [root],
        "branch": False,
        "config_file": False,
    }
    concurrency = [
        c.strip()
        for c in os.environ.get("RELICDIG_COVERAGE_CONCURRENCY", "").split(",")
        if c.strip()
    ]
    if concurrency:
        options["concurrency"] = concurrency
    cov = coverage.Coverage(**options)
    # Coverage of the app is read through the control API, never reported
    # by coverage.py itself, so its end-of-run warnings would only be noise.
    cov.set_option(
        "run:disable_warnings",
        ["no-data-collected", "module-not-imported", "module-not-measured"],
    )
    cov.start()
    _state["cov"] = cov
    _state["root"] = os.path.normcase(os.path.realpath(root))
    from . import positions

    if not positions.install(lambda path: _is_app_file(path, _state["root"])):
        sys.stderr.write("RelicDig: shared-line Python blocks lack instruction evidence "
                         "(requires Python 3.12+ with a free monitoring slot and debug ranges)\n")

    if os.environ.get("PORT"):
        _state["port"] = int(os.environ["PORT"])
        sys.addaudithook(_observe_bind)
    if hasattr(os, "register_at_fork"):
        os.register_at_fork(after_in_child=_after_fork_in_child)
    _start_watcher()


def _is_app_file(path, root):
    try:
        path = os.path.normcase(os.path.realpath(path))
    except (OSError, ValueError, TypeError):
        return False
    if not path.startswith(root + os.sep):
        return False
    parts = path.split(os.sep)
    return "site-packages" not in parts and "dist-packages" not in parts


def _observe_bind(event, args):
    # The audit event precedes bind. Verify the actual listener in the
    # watcher and never keep a server socket alive on the app's behalf.
    if event == "socket.bind":
        sock, addr = args
        if (
            sock.family in (socket.AF_INET, socket.AF_INET6)
            and sock.type == socket.SOCK_STREAM
            and addr[1] == _state["port"]
        ):
            _state["listener"] = weakref.ref(sock)


def _listening():
    if "port" not in _state:
        return True
    ref = _state.get("listener")
    sock = ref and ref()
    if sock is None:
        return False
    try:
        if sock.getsockname()[1] != _state["port"]:
            return False
    except OSError:
        return False

    # Some systems expose SO_ACCEPTCONN but reject getsockopt for it.
    # A successful TCP bind identifies the process. The collector also
    # connects to the application port before declaring the backend ready.
    if not hasattr(socket, "SO_ACCEPTCONN"):
        return True
    try:
        return bool(sock.getsockopt(socket.SOL_SOCKET, socket.SO_ACCEPTCONN))
    except OSError as exc:
        return exc.errno in (errno.ENOPROTOOPT, errno.EOPNOTSUPP)


def _start_watcher():
    if _state["watching"] or _state["server"] is not None:
        return
    _state["watching"] = True
    thread = threading.Thread(target=_watch, name="relicdig-agent-watch")
    thread.daemon = True
    thread.start()


def _watch():
    """Wait for the server, even when a launcher imports application code."""
    root = _state["root"]
    seen = set()
    while _state["server"] is None:
        if not _listening():
            _sleep(0.05)
            continue
        try:
            modules = list(sys.modules.items())
        except RuntimeError:  # the dict changed while it was copied
            modules = []
        for name, module in modules:
            if name in seen:
                continue
            try:
                path = vars(module).get("__file__")
            except TypeError:  # not a module
                continue
            if not path:
                # `__main__` gets its `__file__` once the script starts.
                continue
            seen.add(name)
            if _is_app_file(path, root):
                _serve()
                _state["watching"] = False
                return
        _sleep(0.05)


def _serve():
    from relicdig_agent import control

    host = os.environ.get("RELICDIG_AGENT_HOST") or "127.0.0.1"
    port = int(os.environ.get("RELICDIG_AGENT_PORT") or 0)
    token = os.environ.get("RELICDIG_TOKEN") or ""
    if not port:
        return
    if not token:
        sys.stderr.write("RelicDig agent: RELICDIG_TOKEN is not set; the control API stays closed\n")
        return
    try:
        server = control.start(_state["cov"], host, port, token)
    except OSError as err:
        sys.stderr.write(
            "RelicDig agent: process %d is not measured: %s:%d is taken (%s); "
            "RelicDig measures one process per backend\n" % (os.getpid(), host, port, err)
        )
        return
    _state["server"] = server
    # Child processes of the app must not try to open the API again.
    for key in ("RELICDIG_AGENT_PORT", "RELICDIG_TOKEN"):
        os.environ.pop(key, None)


def _after_fork_in_child():
    _state["watching"] = False
    server = _state["server"]
    if server is not None:
        # Forked by the app itself: the parent keeps the API, the child is not measured.
        _state["server"] = None
        try:
            server.socket.close()
        except OSError:
            pass
        return
    # Forked by a process manager (gunicorn's master forks its workers).
    _start_watcher()
