// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Builds the instrumented copy of a .NET backend.
//!
//! RelicDig writes a probed copy of every measured C# file and asks MSBuild,
//! through `CustomAfterMicrosoftCommonTargets`, to compile those copies instead
//! of the originals, with the probe added. Output goes to its own artifacts
//! folder, so the project's `bin/` and `obj/` are never touched.
//!
//! The scanner cannot tell from syntax alone whether a lambda returns a value
//! or is turned into an expression tree, so the compiler decides: each error
//! inside a probed block steps that block down (`return expr;` → `expr;` → no
//! probe) and the build runs again, at most [`MAX_PASSES`] times. The steps are
//! remembered per file content in `levels.json`, so the next run builds once.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rd_scan::ScannedFile;
use serde::{Deserialize, Serialize};

use super::instrument::{Level, Span, innermost, instrument};
use crate::proc::{Proc, Program};
use crate::{CollectError, Result, log_tail};

pub const MAX_PASSES: usize = 4;

/// One C# file of the backend, as scanned.
#[derive(Debug, Clone)]
pub struct SourceFile<'a> {
    pub path: PathBuf,
    pub text: &'a str,
    pub scan: &'a ScannedFile,
}

#[derive(Debug, Clone)]
pub struct BuildInput<'a> {
    pub name: String,
    /// The `.csproj` to build and start.
    pub entry: PathBuf,
    pub files: Vec<SourceFile<'a>>,
    /// Persistent folder for this backend's copies and build output.
    pub work_dir: PathBuf,
    /// RelicDig's own folder (`.relicdig`), kept out of the projects' default
    /// item globs in case a project file sits above it.
    pub exclude_dir: PathBuf,
    /// Folder holding `dotnet/RelicDigProbe.cs` and `dotnet/RelicDig.targets`.
    pub agents_dir: PathBuf,
    pub log: PathBuf,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
}

/// A measured file in the built app.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeFile {
    pub path: PathBuf,
    pub block_ids: Vec<String>,
    pub parents: Vec<Option<usize>>,
    /// False where the compiler refused the probe; such a block counts as run
    /// when its enclosing block ran.
    pub probed: Vec<bool>,
}

/// The built app and the map from probe numbers back to blocks.
#[derive(Debug, Clone)]
pub struct DotnetApp {
    pub name: String,
    pub entry: PathBuf,
    pub dll: PathBuf,
    pub files: Vec<ProbeFile>,
    pub passes: usize,
    /// Blocks without a probe, as `path: block name`.
    pub unprobed: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct LevelCache {
    /// sha256 of the file → block id → level below `full`.
    files: BTreeMap<String, BTreeMap<String, Level>>,
}

/// A compiler error with a location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub id: String,
    pub message: String,
    pub path: Option<PathBuf>,
    pub at: Option<(u32, u32)>,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.path, self.at) {
            (Some(p), Some((l, c))) => {
                write!(f, "{}({l},{c}): {} {}", p.display(), self.id, self.message)
            }
            (Some(p), None) => write!(f, "{}: {} {}", p.display(), self.id, self.message),
            _ => write!(f, "{} {}", self.id, self.message),
        }
    }
}

/// Errors from Roslyn's SARIF 2.1 logs.
pub fn read_sarif(text: &str) -> Vec<Diagnostic> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for run in v["runs"].as_array().into_iter().flatten() {
        for r in run["results"].as_array().into_iter().flatten() {
            if r["level"].as_str() != Some("error") {
                continue;
            }
            let loc = &r["locations"][0]["physicalLocation"];
            let path = loc["artifactLocation"]["uri"]
                .as_str()
                .and_then(crate::node::url_to_path);
            let at = loc["region"]["startLine"].as_u64().map(|l| {
                (
                    l as u32,
                    loc["region"]["startColumn"].as_u64().unwrap_or(1) as u32,
                )
            });
            out.push(Diagnostic {
                id: r["ruleId"].as_str().unwrap_or("error").to_string(),
                message: r["message"]["text"].as_str().unwrap_or("").to_string(),
                path,
                at,
            });
        }
    }
    out
}

/// Windows paths compare without case and with either slash.
pub(crate) fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

fn xml_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A folder path with a trailing separator, as MSBuild properties expect.
fn dir_prop(p: &Path) -> String {
    let mut s = p.display().to_string();
    if !s.ends_with(std::path::MAIN_SEPARATOR) {
        s.push(std::path::MAIN_SEPARATOR);
    }
    s
}

/// Write `text` unless the file already holds it, so MSBuild's incremental
/// build skips the compiler when nothing changed.
fn write_if_changed(path: &Path, text: &str) -> Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

fn layout(files: &[SourceFile<'_>]) -> String {
    let sizes: Vec<String> = files
        .iter()
        .map(|f| f.scan.blocks.len().to_string())
        .collect();
    format!(
        "// <auto-generated/>\n// Written by `relicdig run`: the number of blocks in each measured file.\n#pragma warning disable\nnamespace RelicDig.Agent\n{{\n    internal static partial class Probe\n    {{\n        private static readonly int[] Sizes = new int[] {{ {} }};\n    }}\n}}\n",
        sizes.join(", ")
    )
}

fn copy_name(i: usize, path: &Path) -> String {
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.cs");
    format!("{i:04}_{stem}")
}

pub fn dotnet_env() -> Vec<(String, String)> {
    vec![
        ("DOTNET_CLI_TELEMETRY_OPTOUT".into(), "1".into()),
        ("DOTNET_NOLOGO".into(), "1".into()),
        ("DOTNET_SKIP_FIRST_TIME_EXPERIENCE".into(), "1".into()),
        ("MSBUILDDISABLENODEREUSE".into(), "1".into()),
    ]
}

/// Run one command to completion with output appended to `log`.
pub(crate) async fn run_to_end(
    program: &Path,
    args: &[String],
    cwd: &Path,
    env: &[(String, String)],
    log: &Path,
    timeout: Duration,
) -> Result<String> {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
    {
        use std::io::Write as _;
        let _ = writeln!(f, "$ {} {}", program.display(), args.join(" "));
    }
    let mut p = Proc::spawn(Program::Exec { program, args }, cwd, env, log)?;
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = p.exited() {
            return Ok(status);
        }
        if started.elapsed() > timeout {
            p.kill().await;
            return Err(CollectError::Timeout {
                secs: timeout.as_secs(),
                what: format!("`{} {}` did not finish", program.display(), args.join(" ")),
                tail: log_tail(log, 30),
            });
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Build the instrumented app.
pub async fn build(input: &BuildInput<'_>) -> Result<DotnetApp> {
    let dotnet = which::which("dotnet").map_err(|_| CollectError::ToolMissing("dotnet".into()))?;
    let work = &input.work_dir;
    let src_dir = work.join("src");
    let out_dir = work.join("out");
    std::fs::create_dir_all(&src_dir)?;
    std::fs::create_dir_all(&out_dir)?;
    if let Some(dir) = input.log.parent() {
        std::fs::create_dir_all(dir)?;
    }

    // Levels remembered from earlier runs, for files whose content is unchanged.
    let cache_path = work.join("levels.json");
    let cache: LevelCache = std::fs::read_to_string(&cache_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut levels: Vec<Vec<Level>> = input
        .files
        .iter()
        .map(|f| {
            let known = cache.files.get(&f.scan.sha256);
            f.scan
                .blocks
                .iter()
                .map(|b| {
                    known
                        .and_then(|k| k.get(&b.id).copied())
                        .unwrap_or(Level::Full)
                })
                .collect()
        })
        .collect();

    let agents = input.agents_dir.join("dotnet");
    let targets = agents.join("RelicDig.targets");
    let probe = agents.join("RelicDigProbe.cs");
    let layout_path = work.join("RelicDigLayout.g.cs");
    let map_path = work.join("RelicDigMap.props");
    write_if_changed(&layout_path, &layout(&input.files))?;
    let copies: Vec<PathBuf> = input
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| src_dir.join(copy_name(i, &f.path)))
        .collect();
    let mut map = String::from("<Project>\n  <ItemGroup>\n");
    for (f, copy) in input.files.iter().zip(&copies) {
        map.push_str(&format!(
            "    <RelicDigSource Include=\"{}\" Instrumented=\"{}\" />\n",
            xml_attr(&f.path.display().to_string()),
            xml_attr(&copy.display().to_string())
        ));
    }
    map.push_str("  </ItemGroup>\n</Project>\n");
    write_if_changed(&map_path, &map)?;

    let args = vec![
        "build".to_string(),
        input.entry.display().to_string(),
        "-nologo".into(),
        // No compiler or MSBuild server outlives the build: RelicDig waits for
        // every process the build starts (they share one job, or process group).
        "--disable-build-servers".into(),
        "-nodeReuse:false".into(),
        "-v:q".into(),
        format!("-p:CustomAfterMicrosoftCommonTargets={}", targets.display()),
        format!("-p:RelicDigMap={}", map_path.display()),
        format!("-p:RelicDigAgent={}", probe.display()),
        format!("-p:RelicDigLayout={}", layout_path.display()),
        format!("-p:RelicDigOut={}", dir_prop(&out_dir)),
        format!("-p:RelicDigEntry={}", input.entry.display()),
        format!("-p:RelicDigExclude={}", dir_prop(&input.exclude_dir)),
        "-p:UseArtifactsOutput=true".into(),
        format!("-p:ArtifactsPath={}", work.join("artifacts").display()),
    ];
    let mut env = dotnet_env();
    env.extend(input.env.iter().cloned());
    let cwd = input
        .entry
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| work.clone());
    let by_path: HashMap<String, usize> = input
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| (path_key(&f.path), i))
        .collect();

    let mut passes = 0;
    loop {
        passes += 1;
        let mut spans: Vec<Vec<Span>> = Vec::with_capacity(input.files.len());
        for (i, f) in input.files.iter().enumerate() {
            let out = instrument(f.text, f.scan, i, &levels[i], &f.path.display().to_string());
            write_if_changed(&copies[i], &out.text)?;
            spans.push(out.spans);
        }
        for entry in std::fs::read_dir(&out_dir)?.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
        let status = run_to_end(&dotnet, &args, &cwd, &env, &input.log, input.timeout).await?;
        if status == "0" {
            break;
        }
        let mut errors = Vec::new();
        for entry in std::fs::read_dir(&out_dir)?.flatten() {
            if entry.path().extension().is_some_and(|e| e == "sarif") {
                errors.extend(read_sarif(
                    &std::fs::read_to_string(entry.path()).unwrap_or_default(),
                ));
            }
        }
        let mut demoted = 0;
        let mut unexplained = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for d in &errors {
            let hit = d.path.as_ref().zip(d.at).and_then(|(p, at)| {
                let fi = *by_path.get(&path_key(p))?;
                Some((fi, innermost(&spans[fi], at)?))
            });
            match hit {
                Some((fi, bi)) => {
                    if seen.insert((fi, bi)) {
                        let counter = &input.files[fi].scan.blocks[bi].counter;
                        let next = levels[fi][bi].demote(counter, d.id == "CS0834");
                        if next != levels[fi][bi] {
                            levels[fi][bi] = next;
                            demoted += 1;
                        }
                    }
                }
                None => unexplained.push(d.clone()),
            }
        }
        tracing::info!(backend = %input.name, pass = passes, errors = errors.len(), demoted, "dotnet build");
        if demoted == 0 || passes >= MAX_PASSES {
            let listed: Vec<String> = if unexplained.is_empty() {
                errors.iter().take(10).map(ToString::to_string).collect()
            } else {
                unexplained
                    .iter()
                    .take(10)
                    .map(ToString::to_string)
                    .collect()
            };
            let detail = if listed.is_empty() {
                log_tail(&input.log, 30)
            } else {
                listed.join("\n")
            };
            return Err(CollectError::Spawn(format!(
                "`dotnet build` of {} failed (exit {status}); see {}\n{detail}",
                input.entry.display(),
                input.log.display()
            )));
        }
    }

    // Remember the steps down for the next run.
    let mut next = LevelCache::default();
    for (i, f) in input.files.iter().enumerate() {
        let below: BTreeMap<String, Level> = f
            .scan
            .blocks
            .iter()
            .zip(&levels[i])
            .filter(|(_, l)| **l != Level::Full)
            .map(|(b, l)| (b.id.clone(), *l))
            .collect();
        if !below.is_empty() {
            next.files.insert(f.scan.sha256.clone(), below);
        }
    }
    let _ = std::fs::write(
        &cache_path,
        serde_json::to_vec_pretty(&next).unwrap_or_default(),
    );

    let dll = std::fs::read_to_string(out_dir.join("entry.txt"))
        .ok()
        .and_then(|t| {
            t.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(PathBuf::from)
        })
        .filter(|p| p.is_file())
        .or_else(|| {
            let name = input.entry.file_stem()?.to_str()?;
            let p = work
                .join("artifacts")
                .join("bin")
                .join(name)
                .join("debug")
                .join(format!("{name}.dll"));
            p.is_file().then_some(p)
        })
        .ok_or_else(|| {
            CollectError::Spawn(format!(
                "`dotnet build` of {} succeeded but the built app was not found under {}",
                input.entry.display(),
                work.join("artifacts").display()
            ))
        })?;

    let mut unprobed = Vec::new();
    let files = input
        .files
        .iter()
        .zip(&levels)
        .map(|(f, lv)| {
            for (b, l) in f.scan.blocks.iter().zip(lv) {
                if *l == Level::Off {
                    unprobed.push(format!("{}: {}", f.scan.path, b.name));
                }
            }
            ProbeFile {
                path: f.path.clone(),
                block_ids: f.scan.blocks.iter().map(|b| b.id.clone()).collect(),
                parents: f.scan.blocks.iter().map(|b| b.parent).collect(),
                probed: lv.iter().map(|l| *l != Level::Off).collect(),
            }
        })
        .collect();
    Ok(DotnetApp {
        name: input.name.clone(),
        entry: input.entry.clone(),
        dll,
        files,
        passes,
        unprobed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_roslyn_sarif() {
        let sarif = r#"{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"csc"}},"results":[
          {"ruleId":"CS8030","level":"error","message":{"text":"Anonymous function converted to a void returning delegate cannot return a value"},
           "locations":[{"physicalLocation":{"artifactLocation":{"uri":"file:///C:/app/Program.cs"},"region":{"startLine":6,"startColumn":70,"endLine":6,"endColumn":76}}}]},
          {"ruleId":"CS8019","level":"note","message":{"text":"Unnecessary using"}},
          {"ruleId":"CS5001","level":"error","message":{"text":"Program does not contain a static 'Main' method"}}
        ]}]}"#;
        let d = read_sarif(sarif);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].id, "CS8030");
        assert_eq!(d[0].at, Some((6, 70)));
        #[cfg(windows)]
        assert_eq!(d[0].path, Some(PathBuf::from(r"C:\app\Program.cs")));
        assert_eq!(d[1].path, None);
        assert_eq!(
            d[1].to_string(),
            "CS5001 Program does not contain a static 'Main' method"
        );
    }

    #[test]
    fn layout_sizes_each_file() {
        let a = rd_scan::scan_source(
            "api",
            "A.cs",
            rd_scan::Lang::CSharp,
            "class A { void M() { } int N() => 1; }",
        )
        .unwrap();
        let files = vec![SourceFile {
            path: PathBuf::from("A.cs"),
            text: "",
            scan: &a,
        }];
        assert!(layout(&files).contains("new int[] { 2 }"));
    }
}
