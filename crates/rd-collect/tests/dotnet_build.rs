// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Builds and runs a small ASP.NET Core app through the .NET collector: the
//! compiler decides how each lambda is probed, and the probe reports per
//! request what ran. Needs the .NET SDK, so it runs only with
//! `RELICDIG_E2E_DOTNET=1`.

use std::path::PathBuf;
use std::time::Duration;

use rd_collect::dotnet::build::{BuildInput, SourceFile, build};
use rd_collect::{Collector, DotnetCollector, RawBackendCoverage, StackCtx, free_port};
use rd_scan::{Lang, scan_source};

const CSPROJ: &str = r#"<Project Sdk="Microsoft.NET.Sdk.Web">
  <PropertyGroup>
    <TargetFramework>net10.0</TargetFramework>
    <Nullable>enable</Nullable>
    <ImplicitUsings>enable</ImplicitUsings>
    <TreatWarningsAsErrors>true</TreatWarningsAsErrors>
  </PropertyGroup>
</Project>
"#;

const PROGRAM: &str = r#"var app = WebApplication.CreateBuilder(args).Build();
var items = new List<int> { 1, 2, 3 };

app.MapGet("/clear", () => items.Clear());
app.MapGet("/count", () => items.AsQueryable().Where(x => x > 1).Count());
app.MapGet("/each", () => { items.ForEach(x => Console.WriteLine(x)); return items.Count; });
app.MapGet("/run", async () => await Task.Run(() => Twice(2)));
app.MapGet("/branch/{n}", (int n) =>
{
    if (n > 1)
    {
        return "big";
    }
    return "small";
});

app.Run();

static int Twice(int n) => n * 2;
"#;

fn enabled() -> bool {
    std::env::var_os("RELICDIG_E2E_DOTNET").is_some()
}

fn agents() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../agents")
}

async fn get(port: u16, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lambdas_are_probed_as_the_compiler_allows() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOTNET=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let app_dir = dir.path().join("app");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(app_dir.join("App.csproj"), CSPROJ).unwrap();
    let program = app_dir.join("Program.cs");
    std::fs::write(&program, PROGRAM).unwrap();
    let scan = scan_source("api", "Program.cs", Lang::CSharp, PROGRAM).unwrap();
    let names: Vec<&str> = scan.blocks.iter().map(|b| b.name.as_str()).collect();
    let block = |name: &str| {
        names
            .iter()
            .position(|n| *n == name)
            .unwrap_or_else(|| panic!("no block `{name}` in {names:?}"))
    };

    let input = BuildInput {
        name: "api".into(),
        entry: app_dir.join("App.csproj"),
        files: vec![SourceFile {
            path: program.clone(),
            text: PROGRAM,
            scan: &scan,
        }],
        work_dir: dir.path().join(".relicdig/dotnet/api"),
        exclude_dir: dir.path().join(".relicdig"),
        agents_dir: agents(),
        log: dir.path().join("build.log"),
        env: Vec::new(),
        timeout: Duration::from_secs(600),
    };
    let app = build(&input).await.unwrap_or_else(|e| panic!("{e}"));
    // Pass 1 tries `return` everywhere; the void lambdas and the expression tree fail.
    assert!(app.passes >= 2, "passes: {}", app.passes);
    let probed = &app.files[0].probed;
    assert!(
        !probed[block(".Where callback")],
        "an expression tree takes no probe"
    );
    assert!(
        probed[block("app.MapGet '/clear' callback")],
        "void lambda, probed as a statement"
    );
    assert!(probed[block("items.ForEach callback")]);
    assert!(probed[block("Task.Run callback")]);
    assert_eq!(
        app.unprobed,
        vec!["Program.cs: .Where callback".to_string()]
    );
    // The user's own folder is untouched.
    assert!(!app_dir.join("bin").exists() && !app_dir.join("obj").exists());

    // A second build remembers the levels and needs one pass.
    let again = build(&input).await.unwrap();
    assert_eq!(again.passes, 1);

    let port = free_port().unwrap();
    let ctx = StackCtx {
        name: "api".into(),
        worker: 0,
        app_port: port,
        cwd: app_dir.clone(),
        root: app_dir.clone(),
        env: Vec::new(),
        log_path: dir.path().join("app.log"),
        agents_dir: agents(),
        ready_timeout: Duration::from_secs(60),
        process: None,
        files: Default::default(),
    };
    let mut c = DotnetCollector::new(app);
    c.start(&ctx).await.unwrap();
    let ran = |cov: RawBackendCoverage| -> Vec<String> {
        let RawBackendCoverage::Blocks { files } = cov else {
            panic!("expected block hits")
        };
        let ids = &files.first().map(|f| f.blocks.clone()).unwrap_or_default();
        scan.blocks
            .iter()
            .filter(|b| ids.contains(&b.id))
            .map(|b| b.name.clone())
            .collect()
    };

    c.reset().await.unwrap();
    assert!(get(port, "/count").await.contains("200 OK"));
    assert_eq!(
        ran(c.snapshot().await.unwrap()),
        ["app.MapGet '/count' callback", ".Where callback"],
        "the unprobed expression tree counts with its enclosing lambda"
    );

    c.reset().await.unwrap();
    get(port, "/run").await;
    get(port, "/branch/5").await;
    assert_eq!(
        ran(c.snapshot().await.unwrap()),
        [
            "app.MapGet '/run' callback",
            "Task.Run callback",
            "app.MapGet '/branch/{n}' callback",
            "if (n > 1)",
            "Twice(int)"
        ]
    );

    c.reset().await.unwrap();
    get(port, "/branch/0").await;
    assert_eq!(
        ran(c.snapshot().await.unwrap()),
        ["app.MapGet '/branch/{n}' callback"]
    );
    assert!(
        ran(c.snapshot().await.unwrap()).is_empty(),
        "TAKE zeroes the counters"
    );
    assert!(c.healthy());
    c.stop().await.unwrap();
    assert!(!c.healthy());
}
