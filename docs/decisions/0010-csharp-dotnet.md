# 0010 — C# and .NET: probes compiled into the app, and `dotnet test`

**Context.** Node backends are measured with V8 precise coverage, which an outside process can switch on, reset and read around every test. .NET has nothing open and built in that does the same. The options were:

1. Microsoft's `dotnet-coverage` can snapshot and reset a running process, but it is closed source. Rejected: RelicDig uses open-source parts only.
2. coverlet (MIT) rewrites compiled assemblies and writes its hits when the process exits. Resetting and reading it per test would mean depending on its internals and installing a .NET tool next to RelicDig.
3. A CLR profiler could rewrite IL as methods are compiled. That is a native library per platform shipped beside the executable, plus an IL rewriter.
4. Put the counters in the source and let the project's own build compile them.

**Decision.** Option 4, with the C# compiler as the judge of anything the syntax leaves open.

- **Scanning.** tree-sitter-c-sharp (MIT) reads `.cs` files.
  - Function-like blocks: methods, constructors, finalizers, operators, accessors and local functions (`method`/`function`), plus lambdas and anonymous methods (`callback`).
  - Branch blocks inside them: `if`/`else` bodies, `switch` sections (C# runs `case A: case B:` as one section, so their labels are merged) and `catch` clauses.
  - Top-level statements run once at start-up, so they are module-level and neutral. The lambdas they register, such as minimal API endpoints, are blocks.
  - Neutral lines: preprocessor directive lines (`#if`, `#region`, …) and lines holding only braces. C# usually puts `{` on its own line.
  - Default excludes: `bin/`, `obj/`, `*.Designer.cs`, `*.g.cs`.
- **Instrumented copies.** `relicdig run` writes a copy of each measured file under `.relicdig/dotnet/<backend>/src`, with `global::RelicDig.Agent.Probe.Hit(file, block);` at the start of every block.
  - No line breaks are added or removed.
  - The copy starts with `#line 1 "<original path>"`, so compiler messages, stack traces and `[CallerFilePath]`/`[CallerLineNumber]` keep naming the original file and line.
- **Build.** `dotnet build <entry>` runs with `CustomAfterMicrosoftCommonTargets` pointing at `agents/dotnet/RelicDig.targets` (MIT).
  - Just before the compiler runs, the hook swaps each listed source of that project for its copy and adds the probe: `agents/dotnet/RelicDigProbe.cs` (MIT, written in C# 7.3 so .NET Standard libraries compile it too) and a generated `RelicDigLayout.g.cs` that sizes the counters.
  - Output goes to `.relicdig/dotnet/<backend>/artifacts` (`UseArtifactsOutput`), so the project's own `bin/` and `obj/` are never touched. `.relicdig/` is also kept out of the projects' default globs.
  - For this build only, analyzers are off and warnings are not errors, so style rules cannot fail the copies.
  - Build servers are off (`--disable-build-servers`). RelicDig waits for every process a build starts (they share a Windows job or a Unix process group, so a timeout can stop them all), and a shared compiler server stays up for minutes after a build.
- **Expression bodies.**
  - A member's `=> expr;` becomes a block body. The declared type says whether it is `return expr;` or `expr;`: `void` members, `async Task`, setters and constructors take `expr;`, and expression-bodied properties take a `get` accessor.
  - A lambda's syntax says neither whether it returns a value nor whether it becomes an expression tree, so the first build uses `{ probe; return expr; }`.
  - Every compiler error (read from the SARIF log the hook asks for) that falls inside a probed block steps that block down: `{ probe; expr; }`, then no probe. `CS0834` (an expression tree, such as an Entity Framework query) goes straight to no probe. The build runs again, at most four times.
  - The steps are remembered per file content in `levels.json`, so later runs build once.
  - A block without a probe counts as run when its enclosing block runs, and the run records a `not_probed` warning naming it.
- **Running.** The backend starts as `dotnet <app>.dll` from the project's folder, with `ASPNETCORE_URLS=http://127.0.0.1:<port>` (unless the config sets it), `PORT`, and the probe's port and token. `launchSettings.json` is not read, so the config's `env` sets `ASPNETCORE_ENVIRONMENT` when the app needs it.
- **The probe.** One counter table per process, shared by every instrumented assembly. It listens on `127.0.0.1` at a port RelicDig picks and answers only requests that carry RelicDig's random token. RelicDig sends `RESET` before each test and `TAKE` after the settle window, as it does with V8 for Node.
- **Lines are block-precise.** A line takes the status of the block that owns it, as on the frontend: a line after an early `return` in a method that ran reads as hit. Node backends stay range-precise.
- **C# tests** (`runner: dotnet`).
  - The test project is built once, and tests are found by reading its C# files: NUnit, xUnit and MSTest test attributes in classes that are not abstract. The title is `Class › Method`, or the display name the attribute gives.
  - Each test runs alone with `dotnet test --no-build --filter "FullyQualifiedName=X|FullyQualifiedName~X\("`, and its outcome comes from a TRX report. The cases of a parameterised test run together as one RelicDig test.

**Consequences.**

- The machine that runs `relicdig run` needs the .NET SDK, version 8 or later (`UseArtifactsOutput` arrived in .NET 8). RelicDig itself stays one Rust executable: the probe and the build hook are text files embedded in it, like the Node bootloader.
- The first build of a run takes as long as a normal build. A build that needs no step-downs, or whose steps are remembered, is incremental. `examples/shop-dotnet` (5 tests) runs in about 20 s on Windows.
- **Verified.**
  - `examples/shop-dotnet` runs the same frontend and API as shop-node as an ASP.NET Core minimal API, with five Playwright for .NET tests on NUnit. Its per-test results are checked against `tests/golden/shop-dotnet.json`, including the receipt sent 50 ms after the response being credited to "guest pays with card", and a crash and restart.
  - `crates/rd-collect/tests/dotnet_build.rs` builds an app with a void lambda, an expression tree and an overloaded `Task.Run` under `TreatWarningsAsErrors`, and checks every step-down and the per-request hits.
  - CI runs both on Linux, Windows and macOS.
- **Not covered yet.**
  - VB.NET and F#; Razor (`.cshtml`, `.razor`) and other generated code; code inside `#if` branches the build leaves out, which reads as never run.
  - An app project with several target frameworks starts with whichever one built last.
  - The Microsoft.Testing.Platform mode of `dotnet test`: tests run in VSTest mode, the default.
