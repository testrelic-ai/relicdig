# shop-dotnet

The example shop from [`shop-node`](../shop-node) with its backend in C#: the same static frontend and the same API, as an ASP.NET Core minimal API (`backend/`), tested by five Playwright for .NET tests on NUnit (`tests/`). One test fails on purpose: the frontend reads `message` where the backend sends `error`.

You need the .NET SDK 8 or later. Once, build the tests and install their browser:

```sh
cd tests
dotnet build
pwsh bin/Debug/net10.0/playwright.ps1 install chromium   # Windows PowerShell 5.1 works too: powershell -File ...
cd ..
```

Then:

```sh
relicdig run --open
```

RelicDig builds the backend with a probe at the start of every method, lambda and branch, into `.relicdig/dotnet/api/` (the project's own `bin/` and `obj/` are not used), starts it, and runs each test alone with `dotnet test`. See [decision 0010](../../docs/decisions/0010-csharp-dotnet.md).

`relicdig.crash.yaml` and `CrashDrill.cs` exist for RelicDig's own crash-recovery test; the configs leave `CrashDrill.cs` out of the scan.
