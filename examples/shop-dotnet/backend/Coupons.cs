// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

namespace Shop.Api;

public sealed class Coupons
{
    private sealed record Coupon(int Percent, DateOnly Expires, decimal? MinSubtotal = null);

    private static readonly Dictionary<string, Coupon> All = new()
    {
        ["SAVE10"] = new Coupon(10, new DateOnly(2099, 12, 31)),
        ["OLD20"] = new Coupon(20, new DateOnly(2020, 1, 1)),
        ["BIG50"] = new Coupon(50, new DateOnly(2099, 12, 31), 500m),
    };

    public IResult Apply(string? code, decimal subtotal)
    {
        if (!All.TryGetValue((code ?? "").ToUpperInvariant(), out var coupon))
        {
            return Results.BadRequest(new { error = "Unknown coupon" });
        }
        if (coupon.Expires < DateOnly.FromDateTime(DateTime.UtcNow))
        {
            return Results.BadRequest(new { error = "Coupon expired" });
        }
        if (coupon.MinSubtotal is decimal min && subtotal < min)
        {
            return Results.BadRequest(new { error = $"Spend ${min} to use this coupon" });
        }
        var discount = Math.Round(subtotal * coupon.Percent) / 100;
        return Results.Ok(new { discount });
    }
}
