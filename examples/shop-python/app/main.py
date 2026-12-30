# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 TestRelic AI and RelicDig contributors
# Example shop backend: FastAPI, the same API as shop-node.

from fastapi import FastAPI
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse
from pydantic import BaseModel

from app import crash_drill
from app.checkout import checkout, refund
from app.coupons import apply_coupon

app = FastAPI()


class CouponRequest(BaseModel):
    code: str | None = None
    subtotal: float = 0


class CheckoutRequest(BaseModel):
    card: str | None = None
    total: float = 0


class RefundRequest(BaseModel):
    orderId: int


@app.exception_handler(RequestValidationError)
async def invalid_request(request, exc):
    return JSONResponse({"error": "invalid request"}, status_code=400)


# A plain `def` runs in FastAPI's thread pool, an `async def` on the event loop.
@app.post("/api/coupons/apply")
def apply(body: CouponRequest):
    ok, result = apply_coupon(body.code, body.subtotal)
    return JSONResponse(result, status_code=200 if ok else 400)


@app.post("/api/checkout")
async def pay(body: CheckoutRequest):
    status, result = checkout(body.card, body.total)
    return JSONResponse(result, status_code=status)


@app.post("/api/refunds")
def refunds(body: RefundRequest):
    status, result = refund(body.orderId)
    return JSONResponse(result, status_code=status)


# Crash drill for RelicDig's own tests (relicdig.crash.yaml); excluded from the scan.
crash_drill.arm(app)
