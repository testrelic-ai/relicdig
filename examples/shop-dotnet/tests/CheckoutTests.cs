// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

using System.Text.RegularExpressions;

namespace Shop.E2E;

[TestFixture]
public class CheckoutTests : ShopTest
{
    [Test(Description = "guest pays with card")]
    public async Task GuestPaysWithCard()
    {
        await Page.GotoAsync("/");
        await Page.FillAsync("#card", "4242 4242 4242 4242");
        await Page.ClickAsync("#pay");
        await Expect(Page.Locator("#message")).ToHaveTextAsync(new Regex(@"Paid\. Order \d+"));
    }

    // Fails on purpose: the frontend reads `message` where the backend sends `error`.
    [Test(Description = "declined card shows error")]
    public async Task DeclinedCardShowsError()
    {
        await Page.GotoAsync("/");
        await Page.FillAsync("#card", "4000 0000 0000 0002");
        await Page.ClickAsync("#pay");
        await Expect(Page.Locator("#message")).ToHaveTextAsync("Payment failed: Card declined");
    }

    [Test(Description = "empty card number blocked")]
    public async Task EmptyCardNumberBlocked()
    {
        await Page.GotoAsync("/");
        await Page.ClickAsync("#pay");
        await Expect(Page.Locator("#message")).ToHaveTextAsync("Enter a card number");
    }
}
