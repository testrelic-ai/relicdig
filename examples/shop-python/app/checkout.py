# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 TestRelic AI and RelicDig contributors

import asyncio
import itertools
import time

orders = {}
receipts = []
order_ids = itertools.count(1000)


def charge_card(card, total):
    declined = card.endswith("0002")
    return {"ok": not declined, "charge_id": f"ch_{card[-4:]}_{round(total * 100)}"}


def send_receipt(order):
    receipts.append({"order_id": order["id"], "sent_at": time.time()})
    print(f"receipt sent for order {order['id']}", flush=True)


def checkout(card, total):
    if not card:
        return 400, {"error": "Card number required"}
    charge = charge_card(card, total)
    if not charge["ok"]:
        return 402, {"error": "Card declined"}
    order = {"id": next(order_ids), "total": total, "charge_id": charge["charge_id"]}
    orders[order["id"]] = order
    # The receipt goes out after the response, like a real job queue would.
    asyncio.get_running_loop().call_later(0.05, send_receipt, order)
    return 201, {"orderId": order["id"]}


def refund(order_id):
    order = orders.get(order_id)
    if not order:
        return 404, {"error": "Unknown order"}
    if order.get("refunded"):
        return 409, {"error": "Already refunded"}
    order["refunded"] = True
    return 200, {"refunded": order["id"]}
