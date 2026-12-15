// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The spec's scan budget: 10,000 files in at most 5 s cold and 1 s warm on 4
//! cores. Ignored by default (it writes 10,000 files); run it with
//! `RAYON_NUM_THREADS=4 cargo test --release -p rd-scan --test budget -- --ignored --nocapture`.

use std::time::Instant;

use rd_scan::{ScanOptions, scan_dir};

fn module(i: usize) -> String {
    let mut s = format!("// file {i}\nimport {{ x }} from './x';\n\n");
    // 10 blocks a file, 100,000 in all: two handlers with an if/else and a
    // callback each, and two helpers.
    for f in 0..2 {
        s.push_str(&format!(
            "export function handler{f}(req, res) {{\n  if (req.body.n > {f}) {{\n    return res.send(x(req.body.n));\n  }} else {{\n    return res.send(0);\n  }}\n}}\n\nexport const cb{f} = (a) => a.map((v) => v * {f});\n\nexport function helper{f}(v) {{\n  return v + {f};\n}}\n\n"
        ));
    }
    s
}

#[test]
#[ignore = "writes 10,000 files; run by hand for the scan budget"]
fn ten_thousand_files_cold_and_warm() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    for i in 0..10_000 {
        let sub = src.join(format!("m{}", i / 100));
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(format!("f{i}.js")), module(i)).unwrap();
    }
    let opts = ScanOptions {
        source: "local".into(),
        source_dir: dir.path().to_path_buf(),
        root: src.clone(),
        include: vec![],
        exclude: vec![],
        skip_dirs: vec![],
        cache_dir: Some(dir.path().join(".relicdig/cache/scan")),
    };
    let t = Instant::now();
    let uncached = scan_dir(&ScanOptions {
        cache_dir: None,
        ..opts.clone()
    })
    .unwrap();
    println!("no cache: {:.2} s", t.elapsed().as_secs_f64());
    drop(uncached);
    let t = Instant::now();
    let cold = scan_dir(&opts).unwrap();
    let cold_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let warm = scan_dir(&opts).unwrap();
    let warm_s = t.elapsed().as_secs_f64();
    let blocks: usize = cold.files.iter().map(|f| f.blocks.len()).sum();
    println!(
        "files {} blocks {blocks}: cold {cold_s:.2} s, warm {warm_s:.2} s (cache hits {})",
        cold.files.len(),
        warm.cache_hits
    );
    assert_eq!(warm.cache_hits, 10_000);
    assert_eq!(warm.files, cold.files);
    assert!(cold_s <= 5.0, "cold scan took {cold_s:.2} s (budget 5 s)");
    assert!(warm_s <= 1.0, "warm scan took {warm_s:.2} s (budget 1 s)");
}
