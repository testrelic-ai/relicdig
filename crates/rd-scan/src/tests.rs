// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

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
            Counter::Body { form, .. } => format!("body {form:?}").to_lowercase(),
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
    assert_eq!(Lang::from_path(Path::new("Cart.cs")), Some(Lang::CSharp));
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

const CS: &str = r#"using System;
namespace Shop.Api;

/// <summary>A cart.</summary>
public sealed class Cart
{
    private readonly List<Item> _items = new();

    public int Count => _items.Count;

    public decimal Total
    {
        get
        {
            return _items.Sum(i => i.Price * i.Qty);
        }
        set => _total = value;
    }

    public Cart(int x) : base() { }

    [HttpPost("{id}")]
    public async Task<int> Add(Item item, int qty = 1)
    {
        #region checks
        if (qty <= 0) throw new ArgumentException("qty");
        else if (qty > 5)
        {
            qty = 5;
        }
        else
            qty++;
#if DEBUG
        Log();
#endif
        #endregion
        switch (item.Kind)
        {
            case Kind.A:
            case Kind.B when qty > 1:
                return 1;
            default:
                break;
        }
        try { await Task.Delay(1); }
        catch (IOException e) when (e.HResult > 0) { Log(); }
        catch { }
        items.ForEach(delegate (int i) { Log(); });
        int Twice(int a) => a * 2;
        return Twice(qty);
    }

    void Fail() => throw new InvalidOperationException();
    async Task Save() => await Task.Delay(1);
    public static Cart operator +(Cart a, Cart b) => a;
    public int this[int i] => _items[i];
}

var app = WebApplication.CreateBuilder(args).Build();
if (app.Environment.IsDevelopment()) { app.UseDeveloperExceptionPage(); }
app.MapGet("/api/products", () => Results.Ok(Catalog.All));
app.MapPost("/api/cart", async (Item i, Cart c) =>
{
    await c.Add(i);
    return Results.Ok();
});
app.Run();
"#;

#[test]
fn csharp_blocks() {
    let f = scan_source("api", "Shop.Api/Cart.cs", Lang::CSharp, CS).unwrap();
    insta::assert_snapshot!(render(&f, CS));
}

#[test]
fn csharp_ids_survive_lines_inserted_above() {
    let a = scan_source("api", "Cart.cs", Lang::CSharp, CS).unwrap();
    let shifted = CS.replacen(
        "namespace Shop.Api;",
        "namespace Shop.Api;\n\n// moved\n",
        1,
    );
    let b = scan_source("api", "Cart.cs", Lang::CSharp, &shifted).unwrap();
    let ids = |f: &ScannedFile| f.blocks.iter().map(|b| b.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&a), ids(&b));
}

#[test]
fn discovers_dotnet_tests() {
    let src = r#"using NUnit.Framework;
namespace Shop.E2E;

public abstract class PageTestBase { [Test] public void Inherited() { } }

[TestFixture]
public class CheckoutTests : PageTestBase
{
    [Test]
    public async Task GuestPaysWithCard() { }

    [Test(Description = "declined card shows error")]
    public async Task Declined() { }

    [TestCase(1)]
    [TestCase(2)]
    public void Quantities(int n) { }

    public void Helper() { }

    public class Nested
    {
        [Fact(DisplayName = "nested fact")]
        public void Works() { }
    }
}

namespace Other
{
    [TestClass]
    public class MsTests
    {
        [TestMethod("ms display")]
        public void One() { }
    }
}
"#;
    let found = discover::discover_in_source("CheckoutTests.cs", Lang::CSharp, src).unwrap();
    let got: Vec<(String, u32, String)> = found
        .iter()
        .map(|t| (t.title.clone(), t.line, t.full_name.clone().unwrap()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                "CheckoutTests › GuestPaysWithCard".into(),
                10,
                "Shop.E2E.CheckoutTests.GuestPaysWithCard".into()
            ),
            (
                "CheckoutTests › declined card shows error".into(),
                13,
                "Shop.E2E.CheckoutTests.Declined".into()
            ),
            (
                "CheckoutTests › Quantities".into(),
                17,
                "Shop.E2E.CheckoutTests.Quantities".into()
            ),
            (
                "Nested › nested fact".into(),
                24,
                "Shop.E2E.CheckoutTests+Nested.Works".into()
            ),
            (
                "MsTests › ms display".into(),
                34,
                "Shop.E2E.Other.MsTests.One".into()
            ),
        ]
    );
}

#[test]
fn directives_are_read_from_the_prologue() {
    let read = |text: &str, lang: Lang| {
        scan_source("web", "app/x.tsx", lang, text)
            .unwrap()
            .directives
    };
    let client = read(
        "// a comment\n'use client';\n\nimport { useState } from 'react';\nexport function A() {}\n",
        Lang::Tsx,
    );
    assert!(client.use_client && !client.use_server && !client.server_only);
    let server = read(
        "\"use server\"\nexport async function act() {}\n",
        Lang::TypeScript,
    );
    assert!(server.use_server && !server.use_client);
    let only = read(
        "import 'server-only';\nimport { db } from './db';\nexport function q() {}\n",
        Lang::TypeScript,
    );
    assert!(only.server_only && !only.use_client);
    // Not a directive: after other code, or inside a function.
    let late = read(
        "import x from 'y';\n'use client';\nfunction f() { 'use server'; }\n",
        Lang::JavaScript,
    );
    assert!(late.is_empty(), "{late:?}");
    // A named import from `server-only` is not the marker import.
    let named = read("import { x } from 'server-only';\n", Lang::TypeScript);
    assert!(!named.server_only);
    // Python and C# have none.
    assert!(read("def f():\n    pass\n", Lang::Python).is_empty());
}

#[test]
fn rescoped_files_get_other_ids_and_keep_everything_else() {
    let plain = scan_source(
        "web",
        "app/shared.ts",
        Lang::TypeScript,
        "export function f(a: number) {\n  if (a) {\n    return 1;\n  }\n  return 0;\n}\n",
    )
    .unwrap();
    let mut scoped = plain.clone();
    scoped.rescope("backend:next");
    assert_eq!(scoped.scope.as_deref(), Some("backend:next"));
    assert_eq!(
        scoped.id,
        rd_model::file_id_scoped("web", "app/shared.ts", Some("backend:next"))
    );
    assert_ne!(scoped.id, plain.id);
    assert_eq!(scoped.blocks.len(), plain.blocks.len());
    for (a, b) in plain.blocks.iter().zip(&scoped.blocks) {
        assert_ne!(a.id, b.id);
        assert_eq!(
            (a.kind, &a.qualified_name, a.probe),
            (b.kind, &b.qualified_name, b.probe)
        );
        assert_eq!(
            b.id,
            rd_model::block_id_scoped(
                "web",
                "app/shared.ts",
                b.kind,
                &b.qualified_name,
                b.ordinal,
                Some("backend:next")
            )
        );
    }
    let rec = scoped.to_record(rd_model::Tier::Backend, Some("next".into()));
    assert_eq!(rec.scope.as_deref(), Some("backend:next"));
    assert_eq!(plain.to_record(rd_model::Tier::Frontend, None).scope, None);
}
