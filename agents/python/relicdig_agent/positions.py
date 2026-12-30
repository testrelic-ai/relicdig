# SPDX-License-Identifier: MIT
# Copyright (c) 2026 TestRelic AI and RelicDig contributors
"""Supplement coverage.py lines with byte offsets on shared Python lines.

PEP 657 columns and the scanner both count UTF-8 bytes. Only instrument
function code, so creating a function at import cannot count as calling it.
"""

import functools
import inspect
import os
import sys

_hits = {}
_monitor = getattr(sys, "monitoring", None)


def reset():
    _hits.clear()


def snapshot(path):
    return sorted(_hits.get(os.path.normcase(path), set()).copy())


def install(is_app_file):
    if (_monitor is None or "no_debug_ranges" in sys._xoptions
            or os.environ.get("PYTHONNODEBUGRANGES")):
        return False
    # Leave debugger, coverage, profiler and optimizer IDs alone.
    for tool in (3, 4):
        try:
            _monitor.use_tool_id(tool, "relicdig")
            break
        except ValueError:
            continue
    else:
        return False

    @functools.lru_cache(maxsize=512)
    def source(filename):
        if filename.startswith("<") or not is_app_file(filename):
            return None
        path = os.path.normcase(os.path.realpath(filename))
        starts = {}
        try:
            with open(path, "rb") as stream:
                offset = 0
                for number, line in enumerate(stream, 1):
                    # A same-line suite or lambda always contains a colon.
                    if b":" in line:
                        starts[number] = offset
                    offset += len(line)
        except OSError:
            return None
        return path, starts

    @functools.lru_cache(maxsize=2048)
    def targets(filename, code):
        # Code objects from different files can compare equal.
        file = source(filename)
        if not file:
            return {}
        path, starts = file
        return {
            index * 2: (path, starts[line] + column)
            for index, (line, _, column, end) in enumerate(code.co_positions())
            if line in starts and column is not None and end != column
        }

    def start(code, offset):
        if not code.co_flags & inspect.CO_NEWLOCALS or not source(code.co_filename):
            return _monitor.DISABLE
        if targets(code.co_filename, code):
            _monitor.set_local_events(tool, code, _monitor.events.INSTRUCTION)
        return _monitor.DISABLE

    def instruction(code, offset):
        point = targets(code.co_filename, code).get(offset)
        if point:
            path, position = point
            _hits.setdefault(path, set()).add(position)
        # The control thread re-arms disabled events on each reset.
        return _monitor.DISABLE

    _monitor.register_callback(tool, _monitor.events.INSTRUCTION, instruction)
    _monitor.register_callback(tool, _monitor.events.PY_START, start)
    _monitor.set_events(tool, _monitor.events.PY_START)
    return True
