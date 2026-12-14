# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 TestRelic AI and RelicDig contributors

from datetime import date

COUPONS = {
    "SAVE10": {"percent": 10, "expires": "2099-12-31"},
    "OLD20": {"percent": 20, "expires": "2020-01-01"},
    "BIG50": {"percent": 50, "expires": "2099-12-31", "min_subtotal": 500},
}


def apply_coupon(code, subtotal):
    coupon = COUPONS.get(str(code or "").upper())
    if not coupon:
        return False, {"error": "Unknown coupon"}
    if date.fromisoformat(coupon["expires"]) < date.today():
        return False, {"error": "Coupon expired"}
    if coupon.get("min_subtotal") and subtotal < coupon["min_subtotal"]:
        return False, {"error": f"Spend ${coupon['min_subtotal']} to use this coupon"}
    discount = round(subtotal * coupon["percent"]) / 100
    return True, {"discount": discount}
