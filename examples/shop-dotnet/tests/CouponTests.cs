// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

namespace Shop.E2E;

[TestFixture]
public class CouponTests : ShopTest
{
    [Test(Description = "apply valid coupon")]
    public async Task ApplyValidCoupon()
    {
        await Page.GotoAsync("/");
        await Page.FillAsync("#coupon", "SAVE10");
        await Page.ClickAsync("#apply");
        await Expect(Page.Locator("#message")).ToHaveTextAsync("Coupon SAVE10 applied");
        await Expect(Page.Locator("#total")).ToHaveTextAsync("$90.00");
    }

    [Test(Description = "reject expired coupon")]
    public async Task RejectExpiredCoupon()
    {
        await Page.GotoAsync("/");
        await Page.FillAsync("#coupon", "OLD20");
        await Page.ClickAsync("#apply");
        await Expect(Page.Locator("#message")).ToHaveTextAsync("Coupon expired");
    }
}
