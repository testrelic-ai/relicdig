// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Child processes in their own process group (job object on Windows), so a
//! kill takes the whole tree with it.

use std::path::Path;
use std::process::Stdio;

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};

use crate::{CollectError, Result};

/// A spawned process tree.
pub struct Proc {
    child: Box<dyn ChildWrapper>,
}

impl std::fmt::Debug for Proc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Proc")
            .field("pid", &self.child.id())
            .finish()
    }
}

/// How to start the process.
pub enum Program<'a> {
    /// An executable and its arguments, no shell.
    Exec {
        program: &'a Path,
        args: &'a [String],
    },
    /// A command line run by the platform shell (`sh -c` / `cmd /d /s /c`).
    Shell(&'a str),
}

impl Proc {
    /// Spawn with stdout and stderr appended to `log`.
    pub fn spawn(
        program: Program<'_>,
        cwd: &Path,
        env: &[(String, String)],
        log: &Path,
    ) -> Result<Proc> {
        if let Some(parent) = log.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)?;
        let err_file = file.try_clone()?;
        let mut cmd = match program {
            Program::Exec { program, args } => CommandWrap::with_new(program, |c| {
                c.args(args);
            }),
            Program::Shell(line) => shell(line),
        };
        cmd.command_mut()
            .current_dir(cwd)
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file));
        #[cfg(windows)]
        cmd.wrap(process_wrap::tokio::JobObject);
        #[cfg(unix)]
        cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
        cmd.wrap(KillOnDrop);
        let child = cmd
            .spawn()
            .map_err(|e| CollectError::Spawn(e.to_string()))?;
        Ok(Proc { child })
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// `Some(status)` once the process has exited.
    pub fn exited(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(
                status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".into()),
            ),
            Ok(None) => None,
            Err(_) => Some("unknown".into()),
        }
    }

    /// Kill the whole tree and wait for it.
    pub async fn kill(&mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), self.child.wait()).await;
    }
}

/// A command line for the platform shell.
pub fn shell(line: &str) -> CommandWrap {
    #[cfg(windows)]
    {
        // `/s` makes cmd strip exactly the outer quotes, keeping the line verbatim.
        let arg = format!("/d /s /c \"{line}\"");
        CommandWrap::with_new("cmd.exe", move |c| {
            c.raw_arg(&arg);
        })
    }
    #[cfg(not(windows))]
    {
        let line = line.to_string();
        CommandWrap::with_new("sh", move |c| {
            c.arg("-c").arg(&line);
        })
    }
}
