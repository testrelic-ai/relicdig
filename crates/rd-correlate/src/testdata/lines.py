# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 TestRelic AI and RelicDig contributors
# The Python line rules' fixture: record_lines.py records what coverage.py reports.


def deco(f):
    return f


@deco
def decorated(x):
    """Docstring."""
    if x:
        y = 1
    else:
        y = 2
    try:
        z = y + 1
    except ValueError:
        z = 0
    finally:
        pass
    return {
        "a": z,
        "b": 2,
    }


def outer():
    def inner():
        return 1
    return inner


def one(): return 1


def grade(n):
    if n > 90:
        return "A"
    elif n > 50:
        return "B"
    else:
        return "C"


def early(flag):
    if flag:
        return None
    message = (
        "not "
        "early"
    )
    return message


def uses_lambda(items):
    return sorted(items,
                  key=lambda i: -i)


async def coro():
    return 1


class K:
    attr = 1

    def method(self):
        return self.attr
