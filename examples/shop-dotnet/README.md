# shop-dotnet

The example shop from [`shop-node`](../shop-node) with its backend in C#: the same static frontend and the same API, as an ASP.NET Core minimal API (`backend/`), tested by five Playwright for .NET tests on NUnit (`tests/`). One test fails on purpose: the frontend reads `message` where the backend sends `error`.

You need the .NET 10 SDK, because both projects target `net10.0` (RelicDig itself needs the .NET SDK 8 or later). Node.js is not needed: Playwright for .NET brings its own driver. Once, build the tests and install their browser:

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

Because one test fails, `relicdig run` exits with 1. The expected per-test results (status, requests, and per file the blocks run and the lines hit and missed) are in [`tests/golden/shop-dotnet.json`](../../tests/golden/shop-dotnet.json). RelicDig's own end-to-end tests, `RELICDIG_E2E_DOTNET=1 cargo test -p relicdig --test examples shop_dotnet -- --test-threads=1`, compare a run with that file, with one stack and with `--workers 4`, check that the receipt sent 50 ms after the response counts for "guest pays with card", and check crash recovery.

`relicdig.crash.yaml` and `CrashDrill.cs` exist for RelicDig's own crash-recovery test; the configs leave `CrashDrill.cs` out of the scan.
