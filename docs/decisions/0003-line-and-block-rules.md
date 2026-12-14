# 0003 — Line ownership, module-level code and branch blocks

**Context.** The spec defines line status per tier (V8 painting for Node, coverage.py lines for Python, block hits for the frontend) and says module-level setup code is neutral. A few cases needed a precise rule so the two tiers agree.

**Decisions.**

1. **Branch blocks exist only inside functions, methods and callbacks.** A module-level `if` runs once at start-up; counting it as a block would make it a permanent "unreached" gap after the start-up counters are discarded.
2. **A branch block's range is its body**, not the `if`/`else`/`case`/`catch` keyword. Lines such as `if (x) {`, `} else {` and `} catch (e) {` belong to the enclosing function, which matches V8, where those keywords are painted by the enclosing function's range.
3. **Header rule:** a line on which a function, method or callback starts is owned by that block (the innermost one, when several start on the line) and is hit exactly when the block is hit. This makes `export async function x() {` and `app.post('/x', async (req, res) => {` read the same on both tiers (lesson 7).
4. **A line with no owning block is neutral**, on every tier, even when V8 paints it with a non-top-level range (class field initialisers). Every line that can be hit or missed is therefore known statically and recorded as `files[].code_lines`; per-test coverage only lists files the test touched, and the union uses `code_lines` for files no test touched.
5. **First code byte** skips whitespace, comments and the closing characters `} ] ) ; ,`. A line made only of those is neutral.
6. **Expression-bodied arrows are callbacks** from the start (M1), instrumented as `(__rd(f,b), expr)`. The example apps contain none, so the golden block counts did not change.

**Consequences.** The frontend tier is block-precise (a line after an early `return` in a hit function shows as hit), while Node backends are range-precise from V8. The report labels both the same way.
