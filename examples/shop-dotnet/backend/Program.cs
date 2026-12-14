// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// Example shop backend: ASP.NET Core minimal API, the same API as shop-node.

using Shop.Api;

var builder = WebApplication.CreateBuilder(args);
builder.Services.AddSingleton<Coupons>();
builder.Services.AddSingleton<Orders>();
var app = builder.Build();

app.MapPost("/api/coupons/apply", (CouponRequest request, Coupons coupons) =>
    coupons.Apply(request.Code, request.Subtotal));

app.MapPost("/api/checkout", (CheckoutRequest request, Orders orders) =>
    orders.Checkout(request.Card, request.Total));

app.MapPost("/api/refunds", (RefundRequest request, Orders orders) =>
    orders.Refund(request.OrderId));

// Crash drill for RelicDig's own tests (relicdig.crash.yaml); excluded from the scan.
CrashDrill.Arm(app);

app.Run();

record CouponRequest(string? Code, decimal Subtotal);

record CheckoutRequest(string? Card, decimal Total);

record RefundRequest(int OrderId);
