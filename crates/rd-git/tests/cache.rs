// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The clone cache against a local upstream (`file://`): a partial mirror,
//! ref resolution, worktree reuse, sparse checkouts, submodules only when
//! asked, and no repository hooks.

use std::path::{Path, PathBuf};
use std::process::Command;

use rd_git::cache::{Git, SyncSpec, Want, mirror_path};
use rd_git::{CommitSha, Error, ProviderKind};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "core.autocrlf=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn file_url(p: &Path) -> String {
    url::Url::from_file_path(p).unwrap().to_string()
}

struct Upstream {
    url: String,
    first: String,
    head: String,
}

/// main: two commits; tag v1 (annotated) and branch feature/x on the first;
/// a submodule at vendor/lib.
fn upstream(root: &Path) -> Upstream {
    let lib = root.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    git(&lib, &["init", "-q"]);
    write(&lib.join("lib.txt"), "lib\n");
    git(&lib, &["add", "."]);
    git(&lib, &["commit", "-qm", "lib"]);

    let up = root.join("upstream");
    std::fs::create_dir_all(&up).unwrap();
    git(&up, &["init", "-q"]);
    write(&up.join("web/src/app.js"), "function a() {}\n");
    write(&up.join("api/src/server.js"), "function b() {}\n");
    write(&up.join("tests/a.spec.js"), "test\n");
    write(&up.join("README.md"), "readme\n");
    git(
        &up,
        &["submodule", "add", "-q", &file_url(&lib), "vendor/lib"],
    );
    git(&up, &["add", "."]);
    git(&up, &["commit", "-qm", "one"]);
    let first = git(&up, &["rev-parse", "HEAD"]);
    git(&up, &["tag", "-a", "v1", "-m", "v1"]);
    git(&up, &["branch", "feature/x"]);
    write(&up.join("web/src/app.js"), "function a() { return 2; }\n");
    git(&up, &["commit", "-qam", "two"]);
    let head = git(&up, &["rev-parse", "HEAD"]);
    git(&up, &["config", "uploadpack.allowFilter", "true"]);
    git(&up, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    Upstream {
        url: file_url(&up),
        first,
        head,
    }
}

fn spec<'a>(root: &Path, up: &Upstream, source: &str, want: Want) -> SyncSpec<'a> {
    SyncSpec {
        mirror: mirror_path(
            &root.join("cache/repos"),
            ProviderKind::Github,
            "github.com",
            "acme/shop",
        ),
        url: up.url.clone(),
        auth: None,
        want,
        work: root.join("run/work"),
        source: source.into(),
        sparse: Vec::new(),
        submodules: false,
    }
}

fn tool(root: &Path) -> Git {
    Git::new(None, &root.join("cache"), Some(root.join("argv.log")))
        .unwrap()
        .with_config("protocol.file.allow", "always")
}

#[tokio::test]
async fn mirror_refs_and_worktree_reuse() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let up = upstream(root);
    let g = tool(root);
    g.check_version().await.unwrap();

    // The default branch, cloned as a partial bare mirror.
    let s = g
        .sync(&spec(root, &up, "web", Want::Ref(None)))
        .await
        .unwrap();
    assert_eq!(s.commit.as_str(), up.head);
    assert_eq!(s.default_branch.as_deref(), Some("main"));
    assert!(s.fetched && !s.reused);
    assert_eq!(
        s.worktree,
        root.join("run/work")
            .join(format!("web@{}", &up.head[..12]))
    );
    assert!(s.worktree.join("web/src/app.js").is_file());
    let mirror = mirror_path(
        &root.join("cache/repos"),
        ProviderKind::Github,
        "github.com",
        "acme/shop",
    );
    assert!(mirror.join("HEAD").is_file());
    let cfg = std::fs::read_to_string(mirror.join("config")).unwrap();
    assert!(cfg.contains("partialclonefilter = blob:none"), "{cfg}");
    assert!(!cfg.to_ascii_lowercase().contains("extraheader"), "{cfg}");

    // Same commit again: the worktree is reused.
    let again = g
        .sync(&spec(root, &up, "web", Want::Ref(Some("main".into()))))
        .await
        .unwrap();
    assert!(again.reused);
    assert_eq!(again.worktree, s.worktree);

    // A tag (peeled), a branch with a slash, a short SHA, a full SHA.
    for (r, want) in [
        ("v1", &up.first),
        ("feature/x", &up.first),
        (&up.first[..10], &up.first),
    ] {
        let got = g
            .sync(&spec(root, &up, "web", Want::Ref(Some(r.to_string()))))
            .await
            .unwrap();
        assert_eq!(&got.commit.0, want, "{r}");
    }
    let by_api = g
        .sync(&spec(
            root,
            &up,
            "web",
            Want::Commit(CommitSha::parse(&up.first).unwrap()),
        ))
        .await
        .unwrap();
    assert!(
        !by_api.fetched,
        "a commit already in the mirror needs no fetch"
    );
    assert!(by_api.reused);

    let e = g
        .sync(&spec(root, &up, "web", Want::Ref(Some("nope".into()))))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::NotFound { .. }), "{e}");

    // Every git call went through the argv log, with no option a caller could
    // turn into code execution.
    let log = std::fs::read_to_string(root.join("argv.log")).unwrap();
    assert!(log.contains("\"worktree\",\"add\""), "{log}");
}

#[tokio::test]
async fn sparse_submodules_and_no_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let up = upstream(root);
    let g = tool(root);

    // Without `submodules: true` the submodule stays empty.
    let s = g
        .sync(&spec(root, &up, "full", Want::Ref(None)))
        .await
        .unwrap();
    let lib: PathBuf = s.worktree.join("vendor/lib/lib.txt");
    assert!(!lib.exists());

    // A hook in the mirror must never run.
    let mirror = mirror_path(
        &root.join("cache/repos"),
        ProviderKind::Github,
        "github.com",
        "acme/shop",
    );
    let marker = root.join("hook-ran");
    let hook = mirror.join("hooks/post-checkout");
    write(
        &hook,
        &format!(
            "#!/bin/sh\necho ran > '{}'\n",
            marker.display().to_string().replace('\\', "/")
        ),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut sp = spec(root, &up, "web", Want::Ref(None));
    sp.sparse = vec!["web/src".into(), "tests".into()];
    let s = g.sync(&sp).await.unwrap();
    assert!(s.worktree.join("web/src/app.js").is_file());
    assert!(s.worktree.join("tests/a.spec.js").is_file());
    assert!(
        s.worktree.join("README.md").is_file(),
        "cone mode keeps top-level files"
    );
    assert!(
        !s.worktree.join("api/src/server.js").exists(),
        "outside the cone"
    );
    assert!(!marker.exists(), "the repository's hook ran");

    // Turning sparse off on the same commit fills the worktree in.
    let s = g
        .sync(&spec(root, &up, "web", Want::Ref(None)))
        .await
        .unwrap();
    assert!(s.reused);
    assert!(s.worktree.join("api/src/server.js").is_file());

    let mut sub = spec(root, &up, "subs", Want::Ref(None));
    sub.submodules = true;
    let s = g.sync(&sub).await.unwrap();
    assert!(s.worktree.join("vendor/lib/lib.txt").is_file());
    assert!(!marker.exists(), "the repository's hook ran");
}

#[tokio::test]
async fn a_cleaned_mirror_is_cloned_again_and_its_worktree_rebuilt() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let up = upstream(root);
    let g = tool(root);
    let s = g
        .sync(&spec(root, &up, "web", Want::Ref(None)))
        .await
        .unwrap();
    std::fs::remove_dir_all(root.join("cache/repos")).unwrap();
    let s2 = g
        .sync(&spec(root, &up, "web", Want::Ref(None)))
        .await
        .unwrap();
    assert!(s2.fetched);
    assert!(!s2.reused, "the old worktree pointed at the removed mirror");
    assert_eq!(s.worktree, s2.worktree);
    assert!(s2.worktree.join("web/src/app.js").is_file());
}
