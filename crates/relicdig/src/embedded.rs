// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Agents embedded in the binary and written to a temp folder at run time, so
//! users install one file.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// (relative path, contents)
const AGENTS: &[(&str, &str)] = &[
    (
        "node/boot.cjs",
        include_str!("../../../agents/node/boot.cjs"),
    ),
    (
        "dotnet/RelicDigProbe.cs",
        include_str!("../../../agents/dotnet/RelicDigProbe.cs"),
    ),
    (
        "dotnet/RelicDig.targets",
        include_str!("../../../agents/dotnet/RelicDig.targets"),
    ),
    (
        "python/sitecustomize.py",
        include_str!("../../../agents/python/sitecustomize.py"),
    ),
    (
        "python/relicdig_agent/__init__.py",
        include_str!("../../../agents/python/relicdig_agent/__init__.py"),
    ),
    (
        "python/relicdig_agent/control.py",
        include_str!("../../../agents/python/relicdig_agent/control.py"),
    ),
    (
        "python/relicdig_agent/positions.py",
        include_str!("../../../agents/python/relicdig_agent/positions.py"),
    ),
    ("LICENSE-MIT", include_str!("../../../agents/LICENSE-MIT")),
];

/// Write the agents (once per content hash) and return their folder.
pub fn agents_dir() -> Result<PathBuf> {
    let mut all = String::new();
    for (p, c) in AGENTS {
        all.push_str(p);
        all.push_str(c);
    }
    let dir = std::env::temp_dir().join(format!("relicdig-agents-{}", rd_model::sha12(&all)));
    for (rel, contents) in AGENTS {
        let path = dir.join(rel);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(*contents) {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("cannot create {}", parent.display()))?;
            }
            std::fs::write(&path, contents)
                .with_context(|| format!("cannot write {}", path.display()))?;
        }
    }
    Ok(dir)
}
