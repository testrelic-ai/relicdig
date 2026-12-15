// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! A small, fixed results file for reporter tests.

use std::collections::BTreeMap;

use rd_model::*;

fn block(id: &str, kind: BlockKind, name: &str, s: u32, e: u32) -> Block {
    Block {
        id: id.into(),
        kind,
        name: name.into(),
        start_line: s,
        end_line: e,
        parent: None,
    }
}

pub fn results() -> Results {
    let fe = FileRecord {
        id: "f_fe".into(),
        tier: Tier::Frontend,
        source: "local".into(),
        path: "src/app.js".into(),
        sha256: "x".into(),
        language: Some("javascript".into()),
        backend: None,
        scope: None,
        blocks: vec![
            block("b_render", BlockKind::Function, "render()", 1, 3),
            block(
                "b_pay",
                BlockKind::Callback,
                "form.addEventListener 'submit' callback",
                5,
                11,
            ),
            block("b_catch", BlockKind::Branch, "catch", 8, 10),
        ],
        code_lines: vec![1, 2, 5, 6, 7, 8, 9],
    };
    let be = FileRecord {
        id: "f_be".into(),
        tier: Tier::Backend,
        source: "local".into(),
        path: "src/server.js".into(),
        sha256: "y".into(),
        language: Some("javascript".into()),
        backend: Some("api".into()),
        scope: None,
        blocks: vec![
            block("b_checkout", BlockKind::Function, "checkout()", 1, 4),
            block("b_refund", BlockKind::Function, "refund()", 6, 8),
        ],
        code_lines: vec![1, 2, 3, 6, 7],
    };
    let cov = |blocks: &[&str], hit: &[u32], miss: &[u32]| FileCoverage {
        blocks: blocks.iter().map(|s| s.to_string()).collect(),
        lines_hit: hit.to_vec(),
        lines_miss: miss.to_vec(),
    };
    let t1 = TestResult {
        id: "t_one".into(),
        title: "checkout › guest pays".into(),
        file: "checkout.spec.js".into(),
        line: 3,
        project: "chromium".into(),
        status: TestStatus::Passed,
        duration_ms: 287,
        settled_ms: 340,
        settle_capped: false,
        error: None,
        trace_id: "abc".into(),
        worker: 0,
        repeat: None,
        repeats: None,
        repeat_statuses: Vec::new(),
        nondeterministic: Vec::new(),
        requests: vec![RequestRecord {
            method: "POST".into(),
            path: "/api/checkout".into(),
            status: 201,
            ms: 3,
            backend: "api".into(),
            traceparent: "00-abc-def-01".into(),
        }],
        coverage: BTreeMap::from([
            (
                "f_fe".to_string(),
                cov(&["b_render", "b_pay"], &[1, 2, 5, 6, 7], &[8, 9]),
            ),
            (
                "f_be".to_string(),
                cov(&["b_checkout"], &[1, 2, 3], &[6, 7]),
            ),
        ]),
    };
    let t2 = TestResult {
        id: "t_two".into(),
        title: "checkout › declined <card> & \"error\"".into(),
        file: "checkout.spec.js".into(),
        line: 9,
        status: TestStatus::Failed,
        duration_ms: 2100,
        error: Some("Error: expected \"Card declined\"\n  at line 12".into()),
        requests: vec![],
        coverage: BTreeMap::from([(
            "f_fe".to_string(),
            cov(&["b_render"], &[1, 2], &[5, 6, 7, 8, 9]),
        )]),
        ..t1.clone()
    };
    Results {
        schema_version: 1,
        tool: Tool {
            name: "relicdig".into(),
            version: "0.1.0".into(),
        },
        run: RunInfo {
            id: "20261213T163212Z-a41f09".into(),
            project: "shop".into(),
            started_at: "2026-12-13T16:32:12Z".into(),
            finished_at: Some("2026-12-13T16:32:24Z".into()),
            wall_ms: 12100,
            workers: 1,
            mode: "spawn".into(),
            config_sha256: "c".into(),
            interrupted: false,
            runner: None,
            frontend_mode: None,
            backends: vec![],
            max_settle_ms: None,
            telemetry: None,
        },
        sources: vec![SourceInfo {
            name: "local".into(),
            kind: SourceKind::Local,
            path: Some("/repo".into()),
            provider: None,
            host: None,
            repo: None,
            git_ref: None,
            commit: None,
        }],
        files: vec![fe, be],
        tests: vec![t1, t2],
        warnings: vec![],
    }
}
