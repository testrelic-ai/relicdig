# shop-python

The example shop from [`shop-node`](../shop-node) with its backend in Python: the same static frontend, the same API as a FastAPI app (`app/`) under uvicorn, and the same five Playwright tests (`tests/`). One test fails on purpose: the frontend reads `message` where the backend sends `error`.

You need Python 3.10 or later and Node.js. Once, install the backend's packages (with coverage.py, which RelicDig's agent needs) and the tests:

```sh
python -m venv .venv                        # optional; then activate it
python -m pip install -r requirements.txt
cd tests && npm ci && npx playwright install chromium && cd ..
```

Then, with that Python first on `PATH`:

```sh
relicdig run --open
```

RelicDig starts the backend with `python -m uvicorn app.main:app --port ${PORT} --workers 1` and its MIT agent on `PYTHONPATH`: coverage.py runs inside the app, and RelicDig resets and reads it around each test. Coupons run in FastAPI's thread pool, checkout on the event loop, and the receipt goes out 50 ms after the response, which the settle window credits to "guest pays with card". See [decision 0012](../../docs/decisions/0012-python-backends.md). `relicdig doctor` checks that Python has coverage.py 7.4 or later, that the start command runs one process, and that Playwright's Chromium is installed.

Because one test fails, `relicdig run` exits with 1. The expected per-test results (status, requests, and per file the blocks run and the lines hit and missed) are in [`tests/golden/shop-python.json`](../../tests/golden/shop-python.json), checked by hand. RelicDig's own end-to-end tests, `RELICDIG_E2E_PYTHON=1 cargo test -p relicdig --test examples shop_python -- --test-threads=1`, compare a run with that file, with one stack and with `--workers 4`, and check crash recovery.

`relicdig.crash.yaml` and `app/crash_drill.py` exist for RelicDig's own crash-recovery test; the configs leave `crash_drill.py` out of the scan.

## In Docker

With a local Docker engine and Docker Compose 2.17 or later (and the tests installed as above, but no local Python), the backend can run in a container instead:

```sh
relicdig -c relicdig.docker.yaml run
```

`compose.yaml` builds the backend's image from the `Dockerfile` (with coverage.py from `requirements.txt`) and adds a Postgres service, which each worker gets its own copy of; the app does not use it. RelicDig publishes the app and its agent on `127.0.0.1` only, mounts the agent read-only, checks that the code in the image is the code in `app/`, and takes everything down at the end. The results are the same as the local run's, also with `--workers 2`, where each worker gets its own Compose project and its own Postgres. See [Docker](../../docs/configuration.md#docker) and [decision 0014](../../docs/decisions/0014-docker-stacks.md). `relicdig.docker-nocov.yaml` exists for RelicDig's own test of an image without coverage.py.
