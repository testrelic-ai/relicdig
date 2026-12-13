// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

use super::*;

/// Compact, reviewable rendering of a scanned file.
fn render(f: &ScannedFile, text: &str) -> String {
    let mut out = String::new();
    for b in &f.blocks {
        let parent = b
            .parent
            .map(|p| f.blocks[p].name.clone())
            .unwrap_or_else(|| "-".into());
        let counter = match b.counter {
            Counter::AfterOpen { pos } => format!("after {:?}", &text[pos.saturating_sub(1)..pos]),
            Counter::Wrap { .. } => "wrap".into(),
            Counter::Expr { .. } => "expr".into(),
            Counter::None => "none".into(),
        };
        let probe_line = text[..b.probe].matches('\n').count() + 1;
        out.push_str(&format!(
            "{:<8} {:<34} L{}-{} probe L{} counter {} | qual {} #{} | parent {}\n",
            b.kind.as_str(),
            b.name,
            b.start_line,
            b.end_line,
            probe_line,
            counter,
            b.qualified_name,
            b.ordinal,
            parent
        ));
    }
    out.push_str("lines:");
    for (i, l) in f.lines.iter().enumerate() {
        let tag = match (l.first_code, l.owner, l.header_of) {
            (None, _, _) => "·".to_string(),
            (Some(_), None, _) => "m".to_string(),
            (Some(_), Some(o), Some(_)) => format!("H{o}"),
            (Some(_), Some(o), None) => format!("{o}"),
        };
        out.push_str(&format!(" {}:{}", i + 1, tag));
    }
    out.push('\n');
    out
}

const JS: &str = r#"// shop frontend
const state = { total: 100 };

export function render() {
  document.querySelector('#total').textContent = String(state.total);
}

async function applyCoupon(code) {
  const res = await fetch('/api/coupons/apply', { method: 'POST' });
  if (!res.ok) {
    show('expired');
    return;
  } else {
    render();
  }
  if (code) return 1;
  else show(code);
}

document.querySelector('#pay').addEventListener('submit', async (event) => {
  event.preventDefault();
  try {
    await fetch('/api/checkout');
  } catch (err) {
    show(err);
  }
  switch (event.type) {
    case 'submit':
      show('a');
      break;
    default:
      show('b');
  }
});

class Cart {
  add(item) { this.items.push(item); }
  total = () => {
    return this.items.reduce((sum, i) => sum + i.price, 0);
  };
}

const helpers = {
  double: (x) => x * 2,
  triple(x) { return x * 3; },
};

fetch('/a').then((r) => { return r.json(); }).then((data) => { render(data); });

if (state.total > 0) {
  console.log('module-level branch is not a block');
}

function App() {
  return <button onClick={() => { applyCoupon('X'); }}>Pay</button>;
}
"#;

#[test]
fn javascript_blocks() {
    let f = scan_source("web", "src/app.js", Lang::JavaScript, JS).unwrap();
    insta::assert_snapshot!(render(&f, JS));
}

const TS: &str = r#"import express from 'express';

interface Order { id: string }

export abstract class Repo<T> {
  abstract find(id: string): T;
  save(order: T): void {
    if (!order) {
      throw new Error('missing');
    }
  }
}

export const router = express.Router();

router.post('/api/checkout', async (req: Request, res: Response) => {
  const order = req.body as Order;
  res.json(order);
});

function overload(a: string): string;
function overload(a: any): any {
  return a;
}
"#;

#[test]
fn typescript_blocks() {
    let f = scan_source("api", "src/routes.ts", Lang::TypeScript, TS).unwrap();
    insta::assert_snapshot!(render(&f, TS));
}

const TSX: &str = r#"export function CheckoutForm({ onPay }: { onPay: (n: string) => void }) {
  const handlePay = (number: string) => {
    if (!number) {
      return;
    }
    onPay(number);
  };
  return <form onSubmit={(e) => { e.preventDefault(); handlePay('4242'); }} />;
}
"#;

#[test]
fn tsx_blocks() {
    let f = scan_source("web", "src/Checkout.tsx", Lang::Tsx, TSX).unwrap();
    insta::assert_snapshot!(render(&f, TSX));
}

const PY: &str = r#"from fastapi import FastAPI

app = FastAPI()

class Cart:
    def total(self, items):
        """Sum the prices."""
        if not items:
            return 0
        elif len(items) == 1:
            return items[0].price
        else:
            return sum(i.price for i in items)

@app.post("/api/checkout")
async def checkout(body: dict):
    try:
        charge(body["card"])
    except KeyError as err:
        return {"error": str(err)}
    match body.get("kind"):
        case "guest":
            return {"ok": True}
        case _:
            return {"ok": False}

key = lambda item: item.price

if __name__ == "__main__":
    print("module level")
"#;

#[test]
fn python_blocks() {
    let f = scan_source("api", "app/main.py", Lang::Python, PY).unwrap();
    insta::assert_snapshot!(render(&f, PY));
}

#[test]
fn ids_survive_lines_inserted_above() {
    let before = scan_source("web", "src/app.js", Lang::JavaScript, JS).unwrap();
    let edited = format!("// a new comment\nimport x from './x.js';\n\n{JS}");
    let after = scan_source("web", "src/app.js", Lang::JavaScript, &edited).unwrap();
    let a: Vec<&str> = before.blocks.iter().map(|b| b.id.as_str()).collect();
    let b: Vec<&str> = after.blocks.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(a, b);
    assert_eq!(after.blocks[0].start_line, before.blocks[0].start_line + 3);
}

#[test]
fn ids_depend_on_source_and_path() {
    let a = scan_source("web", "src/app.js", Lang::JavaScript, JS).unwrap();
    let b = scan_source("web2", "src/app.js", Lang::JavaScript, JS).unwrap();
    assert_ne!(a.blocks[0].id, b.blocks[0].id);
    assert_ne!(a.id, b.id);
}

#[test]
fn utf8_and_crlf_are_handled() {
    let text = "function greet() {\r\n  const s = '日本語 😀';\r\n  if (s) {\r\n    return s;\r\n  }\r\n}\r\n";
    let f = scan_source("web", "a.js", Lang::JavaScript, text).unwrap();
    assert_eq!(f.blocks.len(), 2);
    assert_eq!(f.blocks[1].start_line, 3);
    assert_eq!(f.code_lines(), vec![1, 2, 3, 4]);
}

#[test]
fn discovers_playwright_tests() {
    let text = r#"import { test, expect } from '@playwright/test';
test.describe('checkout', () => {
  test('guest pays with card', async ({ page }) => {});
  test.describe('errors', () => {
    test('declined card shows error', async () => {});
  });
});
test('top level', async () => {});
it.only("mocha style", () => {});
test(`template title`, async () => {});
"#;
    let tests = discover::discover_in_source("checkout.spec.js", Lang::JavaScript, text).unwrap();
    let got: Vec<String> = tests
        .iter()
        .map(|t| format!("{}:{} {}", t.file, t.line, t.title))
        .collect();
    assert_eq!(
        got,
        [
            "checkout.spec.js:3 checkout › guest pays with card",
            "checkout.spec.js:5 checkout › errors › declined card shows error",
            "checkout.spec.js:8 top level",
            "checkout.spec.js:9 mocha style",
            "checkout.spec.js:10 template title",
        ]
    );
}

#[test]
fn language_by_extension() {
    use std::path::Path;
    assert_eq!(Lang::from_path(Path::new("a.jsx")), Some(Lang::JavaScript));
    assert_eq!(Lang::from_path(Path::new("a.mjs")), Some(Lang::JavaScript));
    assert_eq!(Lang::from_path(Path::new("a.ts")), Some(Lang::TypeScript));
    assert_eq!(Lang::from_path(Path::new("a.tsx")), Some(Lang::Tsx));
    assert_eq!(Lang::from_path(Path::new("a.d.ts")), None);
    assert_eq!(Lang::from_path(Path::new("a.py")), Some(Lang::Python));
    assert_eq!(Lang::from_path(Path::new("a.css")), None);
}

#[test]
fn scan_dir_excludes_and_caches() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("src");
    for p in [
        "src/app.js",
        "src/node_modules/lib/index.js",
        "src/app.test.js",
        "src/vendor.min.js",
        "src/types.d.ts",
        "src/ignored.js",
        "src/ok.ts",
    ] {
        let full = dir.path().join(p);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, "function f() { return 1; }\n").unwrap();
    }
    std::fs::write(dir.path().join(".gitignore"), "src/ignored.js\n").unwrap();
    let opts = ScanOptions {
        source: "local".into(),
        source_dir: dir.path().to_path_buf(),
        root,
        include: vec![],
        exclude: vec![],
        skip_dirs: vec![],
        cache_dir: Some(dir.path().join("cache")),
    };
    let out = scan_dir(&opts).unwrap();
    let paths: Vec<&str> = out.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["src/app.js", "src/ok.ts"]);
    assert_eq!(out.cache_hits, 0);
    let again = scan_dir(&opts).unwrap();
    assert_eq!(again.cache_hits, 2);
    assert_eq!(again.files, out.files);
}
