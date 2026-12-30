# 0012 — Python backends: coverage.py through an agent in the app

**Context.** The spec measures Python backends with a small MIT agent that `sitecustomize` loads into the app: coverage.py runs in the process, and a control API resets it before each test and reads it after. Its correlation rule is "hit = executed lines, miss = executable lines that did not run, then neutral module-level code". Building it showed where that recipe needed a precise rule.

**Decision.**

- **Agent** (`agents/python/sitecustomize.py`, `agents/python/relicdig_agent/`, MIT, standard library plus coverage.py). It does nothing unless `RELICDIG_AGENT_PORT` is set. It then starts `coverage.Coverage(data_file=None, source=[root], branch=False, config_file=False)`, with `concurrency` from `RELICDIG_COVERAGE_CONCURRENCY`. Without coverage.py 7.4 or later it prints one line naming the Python and the `pip` command, then exits with code 86; the collector reports that as a missing requirement (run exit code 3). Any `sitecustomize` it shadows (a virtualenv's, a Linux distribution's) runs afterwards.
- **Which process listens.** A daemon thread checks every 50 ms for both an imported module under the backend root and a listening socket on the configured app port. The `socket.bind` audit event supplies a weak reference. Because the event precedes the bind, the watcher verifies the bound TCP port and checks `SO_ACCEPTCONN` where supported. The collector independently connects to the app port before declaring readiness. This leaves the environment intact for a launcher’s child. Native binds invisible to Python can cause a readiness timeout. A reloader's parent or a process manager that never imports the app stays quiet. After a fork, a child of an unbound parent (a gunicorn worker) watches again, and a child of the app does not. Once bound, the agent removes its port and token from `os.environ`. The socket is bound exclusively on Windows, where `SO_REUSEADDR` would let a second process share it. Every request needs the token (constant-time compare). The API listens on `127.0.0.1` unless `RELICDIG_AGENT_HOST` says otherwise (for Docker, M7).
- **Reset without a restart.** The spec's reset stops, erases and restarts coverage.py. Called from the agent's own thread, a restart stops measuring every other thread under the C and Python tracers, because their trace functions are per thread and `start()` re-arms only new threads. Reset instead calls `get_data().erase()`: `get_data()` moves what the tracers hold into the data and empties their buffers in place. It then calls `sys.monitoring.restart_events()`, because the `sys.monitoring` core (the default on Python 3.14) switches a line's event off after its first run. The sys.monitoring, C and Python tracers gave identical results, reset from a second thread like the agent's.
- **Snapshot** returns the raw executed lines (`CoverageData.lines`) and the statements from `analysis2`, cached per file until its size or modification time changes.
- **Line rules** (`rd_correlate::correlate_lines`):
  - A block is hit when an executed line falls inside its body and outside its nested blocks. coverage.py reports a `def` line when the definition runs, never when the function is called. An executed header line therefore counts for the enclosing block. For a shared line the live agent supplies executed UTF-8 byte positions from `sys.monitoring` and `co_positions()`. The innermost body containing each position gets credit. Definition and construction instructions precede the body probe. The agent disables each instruction event after its first hit and clears the offsets on reset. Older recordings without a positions field retain the line-only rule.
  - Header lines follow their block (decision 0003). Executed lines are hit, statements that did not run are missed, and module-level lines are neutral.
  - coverage.py does not report some code lines: `else:`, `finally:`, docstrings and a statement's continuation lines. Such a line takes the status of the next reported line of its block, else the previous one, else the block's. Every line in `code_lines` is therefore hit or missed in each test that touched the file, as on the other tiers, and the union stays right.

**Verified.** `examples/shop-python` is the shop-node frontend and Playwright tests with a FastAPI backend: 16 blocks, one function per endpoint and no router. Coupons run in FastAPI's thread pool, checkout on the event loop, and the receipt is scheduled 50 ms after the response with `loop.call_later`. Every block and every hit and missed line of `tests/golden/shop-python.json` was checked by hand against the source. The frontend results (test IDs, statuses, requests, lines) equal shop-node's golden file.

| Test | Frontend blocks | Backend blocks | Requests |
| --- | --- | --- | --- |
| apply valid coupon | 4/10 | 2/16 | 1 |
| reject expired coupon | 4/10 | 3/16 | 1 |
| guest pays with card | 3/10 | 4/16 (with `send_receipt()`) | 1 |
| declined card shows error (fails) | 3/10 | 4/16 | 1 |
| empty card number blocked | 3/10 | 0/16 | 0 |

The union is 9/10 frontend and 8/16 backend blocks. The crash drill (`relicdig.crash.yaml`) gives `infra_error` with the log tail, a restart, a passing next test and exit code 5. The correlator's snapshot test feeds 15 recorded agent payloads (`crates/rd-correlate/src/testdata`). The collector tests (`crates/rd-collect/tests/python_agent.rs`) cover per-request lines and reset, the token (401), a reloader-style parent, a forked worker (Linux and macOS) and an old coverage.py. CI runs all of these on Python 3.12, whose default core is the C tracer. Locally they ran on 3.14 with all three cores.

Surprises: `except ValueError:` is a statement, so it reads missed when nothing was raised, where V8 paints `catch` with its function. Python's conditional expression (`200 if ok else 400`) is not a block, unlike a JavaScript ternary. FastAPI's validation handler is a block no test reaches, like shop-node's `catch`.

**Consequences.**

- One process per backend. Use one worker and no reloader; a second worker's requests are not measured.
- Precise shared lines require CPython 3.12+, debug ranges and an available monitoring slot. When unavailable the agent logs a warning and omits speculative hits.
- Work in another process (a Celery worker) or after `max_settle_ms` is not attributed.
- Not yet tested: gevent and eventlet (`RELICDIG_COVERAGE_CONCURRENCY`), and very large apps. On every read after new activity, coverage.py walks `root` for files that never ran.
- The app's own coverage settings (`.coveragerc`, `pyproject.toml`) are not read.
