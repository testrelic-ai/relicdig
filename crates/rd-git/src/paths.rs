// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Where RelicDig keeps its settings and its clone cache.

use std::path::PathBuf;

use crate::{Error, Result};

/// The config folder (account index, the opt-in credentials file) and the
/// cache folder (bare mirrors, approvals).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub config: PathBuf,
    pub cache: PathBuf,
}

fn var(lookup: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<PathBuf> {
    lookup(name)
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
}

impl Dirs {
    /// `RELICDIG_CONFIG_DIR` / `RELICDIG_CACHE_DIR` first; then
    /// `$XDG_CONFIG_HOME/relicdig` and `$XDG_CACHE_HOME/relicdig`; then
    /// `%APPDATA%\relicdig` and `%LOCALAPPDATA%\relicdig\cache` on Windows,
    /// `~/.config/relicdig` and `~/.cache/relicdig` elsewhere.
    pub fn from_env(lookup: &dyn Fn(&str) -> Option<String>) -> Result<Dirs> {
        let home = || {
            var(lookup, "HOME")
                .or_else(|| var(lookup, "USERPROFILE"))
                .ok_or_else(|| {
                    Error::Usage(
                        "cannot find your home folder; set RELICDIG_CONFIG_DIR and RELICDIG_CACHE_DIR"
                            .into(),
                    )
                })
        };
        let config = match var(lookup, "RELICDIG_CONFIG_DIR") {
            Some(p) => p,
            None => match var(lookup, "XDG_CONFIG_HOME") {
                Some(p) => p.join("relicdig"),
                None if cfg!(windows) => match var(lookup, "APPDATA") {
                    Some(p) => p.join("relicdig"),
                    None => home()?.join(".config").join("relicdig"),
                },
                None => home()?.join(".config").join("relicdig"),
            },
        };
        let cache = match var(lookup, "RELICDIG_CACHE_DIR") {
            Some(p) => p,
            None => match var(lookup, "XDG_CACHE_HOME") {
                Some(p) => p.join("relicdig"),
                None if cfg!(windows) => match var(lookup, "LOCALAPPDATA") {
                    Some(p) => p.join("relicdig").join("cache"),
                    None => home()?.join(".cache").join("relicdig"),
                },
                None => home()?.join(".cache").join("relicdig"),
            },
        };
        Ok(Dirs { config, cache })
    }

    /// `<cache>/repos`
    pub fn repos(&self) -> PathBuf {
        self.cache.join("repos")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_dirs_win() {
        let lookup = |k: &str| match k {
            "RELICDIG_CONFIG_DIR" => Some("/c".to_string()),
            "RELICDIG_CACHE_DIR" => Some("/k".to_string()),
            "HOME" => Some("/home/u".to_string()),
            _ => None,
        };
        let d = Dirs::from_env(&lookup).unwrap();
        assert_eq!(d.config, PathBuf::from("/c"));
        assert_eq!(d.repos(), PathBuf::from("/k").join("repos"));
    }

    #[test]
    fn xdg_dirs() {
        let lookup = |k: &str| match k {
            "XDG_CONFIG_HOME" => Some("/x/config".to_string()),
            "XDG_CACHE_HOME" => Some("/x/cache".to_string()),
            _ => None,
        };
        let d = Dirs::from_env(&lookup).unwrap();
        assert_eq!(d.config, PathBuf::from("/x/config").join("relicdig"));
        assert_eq!(d.cache, PathBuf::from("/x/cache").join("relicdig"));
    }
}
