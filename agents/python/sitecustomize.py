# SPDX-License-Identifier: MIT
# Copyright (c) 2026 TestRelic AI and RelicDig contributors
#
# RelicDig's Python agent loader. RelicDig puts this folder first on
# PYTHONPATH, so Python imports this file at start-up (the `site` module
# imports `sitecustomize`). It does nothing unless RELICDIG_AGENT_PORT is set.
# Then it starts coverage.py and, once the process imports the app's own code,
# a small control API for RelicDig (see relicdig_agent/__init__.py).
#
# Any other `sitecustomize` this file shadows (a virtualenv's or a Linux
# distribution's) is run afterwards, so the app starts as it would without
# RelicDig.

import os as _os
import sys as _sys


def _relicdig_chain_load():
    """Run the next `sitecustomize` on sys.path, the one this file hides."""
    import importlib.machinery
    import importlib.util

    here = _os.path.normcase(_os.path.dirname(_os.path.abspath(__file__)))
    rest = [
        p
        for p in _sys.path
        if _os.path.normcase(_os.path.abspath(p or _os.curdir)) != here
    ]
    spec = importlib.machinery.PathFinder.find_spec("sitecustomize", rest)
    if spec is None or spec.loader is None:
        return
    module = importlib.util.module_from_spec(spec)
    previous = _sys.modules.get("sitecustomize")
    _sys.modules["sitecustomize"] = module
    try:
        spec.loader.exec_module(module)
    except BaseException:
        if previous is None:
            _sys.modules.pop("sitecustomize", None)
        else:
            _sys.modules["sitecustomize"] = previous
        raise


if _os.environ.get("RELICDIG_AGENT_PORT"):
    try:
        import relicdig_agent as _relicdig_agent

        _relicdig_agent.install()
    except Exception as _err:  # never stop the app over the agent itself
        _sys.stderr.write("RelicDig agent: not started: %r\n" % (_err,))

try:
    _relicdig_chain_load()
except Exception as _err:
    _sys.stderr.write("RelicDig agent: the shadowed sitecustomize failed: %r\n" % (_err,))
