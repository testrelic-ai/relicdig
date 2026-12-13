# 0001 — YAML parsing with serde-saphyr

**Context.** The prototype used `serde_yaml`, which is archived. The spec asked to evaluate `serde-saphyr` and `serde_norway` and record the choice. RelicStratum also needs the line of every key, so that each config error can name a line.

**Decision.** Use `serde-saphyr` 3.x, a pure-Rust YAML 1.2 deserializer, maintained and panic-free. Config files are parsed into a `serde_json::Value` tree first, so all three formats (YAML, JSON, TXT) go through one serde model. Key lines come from the parser that `serde-saphyr` re-exports (`granit_parser`), so no second YAML parser is compiled in. `serde_norway` was not chosen: it wraps `unsafe-libyaml` (C translated to unsafe Rust), and YAML 1.1 quirks such as `on: yes` becoming booleans would leak into configs.

**Consequences.** RelicStratum does not need to *write* YAML; `init` renders its starter configs from templates. If YAML output is ever needed, `serde-saphyr` has a serializer too.
