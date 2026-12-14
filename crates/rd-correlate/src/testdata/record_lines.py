# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 TestRelic AI and RelicDig contributors
"""Record what RelicDig's Python agent reports for calls into lines.py.

    python record_lines.py > lines.payloads.json

Needs coverage>=7.4. Like the agent's control thread, a second thread resets
and reads the data while the calls run on the main thread.
"""

import asyncio
import json
import os
import sys
import threading

here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(here, "..", "..", "..", "..", "agents", "python"))
sys.path.insert(0, here)

import coverage  # noqa: E402
from relicdig_agent.control import Agent  # noqa: E402

cov = coverage.Coverage(data_file=None, source=[here], branch=False, config_file=False)
cov.start()
import lines  # noqa: E402

agent = Agent(cov, "token")
CALLS = [
    ("decorated(1)", lambda: lines.decorated(1)),
    ("decorated(0)", lambda: lines.decorated(0)),
    ("outer()", lambda: lines.outer()),
    ("outer()()", lambda: lines.outer()()),
    ("one()", lambda: lines.one()),
    ("grade(95)", lambda: lines.grade(95)),
    ("grade(70)", lambda: lines.grade(70)),
    ("grade(10)", lambda: lines.grade(10)),
    ("early(True)", lambda: lines.early(True)),
    ("early(False)", lambda: lines.early(False)),
    ("uses_lambda([3, 1, 2])", lambda: lines.uses_lambda([3, 1, 2])),
    ("uses_lambda([])", lambda: lines.uses_lambda([])),
    ("coro()", lambda: asyncio.run(lines.coro())),
    ("K().method()", lambda: lines.K().method()),
    ("nothing", lambda: None),
]


def in_thread(fn):
    out = []
    t = threading.Thread(target=lambda: out.append(fn()))
    t.start()
    t.join()
    return out[0]


steps = []
for name, call in CALLS:
    in_thread(agent.reset)
    call()
    snap = in_thread(agent.snapshot)
    files = [v for k, v in snap.items() if os.path.basename(k) == "lines.py"]
    step = files[0] if files else {"executed": [], "executable": []}
    steps.append({"call": name, "executed": step["executed"], "executable": step["executable"]})
health = agent.health()
cov.stop()
print(
    json.dumps(
        {"python": health["python"], "coverage": health["coverage"], "core": health["core"], "steps": steps},
        indent=1,
    )
)
