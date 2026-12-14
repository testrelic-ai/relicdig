// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

namespace Shop.E2E;

/// <summary>
/// The only contract with RelicDig: read the base URL from an environment variable.
/// </summary>
public abstract class ShopTest : PageTest
{
    private static readonly string BaseUrl =
        Environment.GetEnvironmentVariable("E2E_BASE_URL") ?? "http://127.0.0.1:8080";

    public override BrowserNewContextOptions ContextOptions() => new()
    {
        BaseURL = BaseUrl,
        ServiceWorkers = ServiceWorkerPolicy.Block,
    };

    [SetUp]
    public void ShortExpectTimeout() => SetDefaultExpectTimeout(2_000);
}
