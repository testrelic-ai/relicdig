# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 TestRelic AI and RelicDig contributors
"""Crash drill for RelicDig's own tests (relicdig.crash.yaml).

With SHOP_CRASH_ONCE set to a file path, the first request kills the process,
once per marker file. The example's configs exclude this file from the scan,
so it adds no blocks.
"""

import os


def arm(app):
    marker = os.environ.get("SHOP_CRASH_ONCE")
    if not marker or os.path.exists(marker):
        return
    with open(marker, "w") as f:
        f.write("crashed\n")

    @app.middleware("http")
    async def crash(request, call_next):
        os._exit(1)
