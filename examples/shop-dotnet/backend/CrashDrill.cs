// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

namespace Shop.Api;

/// <summary>
/// Crash drill for RelicDig's own tests (relicdig.crash.yaml): with
/// SHOP_CRASH_ONCE set to a file path, the first request kills the process,
/// once per marker file. The example's configs exclude this file from the
/// scan, so it adds no blocks and is built as it is.
/// </summary>
internal static class CrashDrill
{
    public static void Arm(WebApplication app)
    {
        var marker = Environment.GetEnvironmentVariable("SHOP_CRASH_ONCE");
        if (string.IsNullOrEmpty(marker) || File.Exists(marker))
        {
            return;
        }
        File.WriteAllText(marker, "crashed\n");
        app.Use((HttpContext context, RequestDelegate next) =>
        {
            System.Diagnostics.Process.GetCurrentProcess().Kill();
            return next(context);
        });
    }
}
