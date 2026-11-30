> **Archived — Consolidated into `robertguss/keel-stack`**
>
> `mapkeel` now lives in the unified [`keel-stack`](https://github.com/robertguss/keel-stack/tree/main/crates/mapkeel) monorepo as **`keel map`**.
> Install the single `keel` binary from [keel.robertguss.com](https://keel.robertguss.com/) — and run `keel shims install` if you want to keep invoking `mapkeel` directly via multi-call symlink.

# ⚓ mapkeel

[![CI](https://github.com/robertguss/mapkeel/actions/workflows/ci.yml/badge.svg)](https://github.com/robertguss/mapkeel/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/robertguss/mapkeel)](https://github.com/robertguss/mapkeel/releases)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

**Blazing-fast, zero-Java, zero-Graphviz Rust replacement for SchemaSpy: database cataloger, interactive inline SVG & Mermaid ER diagrams, schema anomaly detector, and automatic implicit cross-schema FK discovery — built for Humans (DX) and AI Agents (AX).**

Part of the **Keel Data Stack** (`datakeel` · `sqlkeel` · `loadkeel` · `fetchkeel` · `runkeel` · `dapkeel` · `statkeel` · **`mapkeel`**).

---

## Why `mapkeel`?

- **Zero Java · Zero JDBC `.jar`s · Zero Graphviz:** One single native Rust binary for PostgreSQL and SQLite.
- **Automatic Implicit & Cross-Schema FK Discovery:** Modern data lakes (`populi.*`, `canvas.*`, `watermark.*`, `seed.*`) rarely have declared SQL `FOREIGN KEY` constraints across schemas. `mapkeel` samples key columns in `O(cols)` read-only queries and discovers undocumented join edges — including **empirical cardinality (`1:1`, `N:1`, `1:N`)**, **match coverage %**, and **normalization hazards** (e.g., `strip_leading_zeros` when one system stores `1001` and another stores `001001`).
- **4 Outputs from One Command:**
  - `--html catalog.html` — Self-contained offline interactive Data Catalog with **zoomable inline SVG ER diagram** (solid = declared FK, dashed = discovered implicit edge, click any box to jump to its column spec).
  - `--mermaid er.mmd` — Drop-in Mermaid `erDiagram`.
  - `--md schema.md` — GitHub-flavored Markdown data dictionary with embedded Mermaid diagram.
  - `--format agent` — Compact ~50-line **whole-database map** so AI agents immediately know every table, row count, PK, declared FK, and verified cross-schema join path.
- **SchemaSpy-Grade Anomalies:** Flags missing primary keys (`A001`), unindexed foreign keys (`A002`), empty tables (`A003`), wide tables (`A004`), single-column tables (`A005`), FK type mismatches (`A006`), isolated tables (`A007`), and duplicate indexes (`A008`).
- **Schema Snapshot Drift (`mapkeel diff`):** Save a JSON snapshot (`mapkeel map <db> --snapshot baseline.json`) and diff snapshot-vs-snapshot, snapshot-vs-live-DB, or live-DB-vs-live-DB to catch breaking drops, type/nullability changes (distinguishing safe widening like `int4 → int8`), PK/index/FK changes, and newly introduced anomalies — with `--fail-on-breaking`, `--html`, and PR-ready `--md` output.
- **One-Command Contract Bootstrapping (`mapkeel init-contracts`):** Export ODCS v3.2.0 YAML or `datakeel.toml` contracts for an entire schema in milliseconds.

---

## Quick Start

```bash
# Install from source (or prebuilt wheels/binaries on GitHub Releases)
cargo install --git https://github.com/robertguss/mapkeel

# 1. Generate offline HTML catalog + inline SVG ER + Markdown + Mermaid
mapkeel map "$DATABASE_URL" \
  --schema populi,canvas \
  --html docs/catalog.html \
  --md docs/schema.md \
  --mermaid docs/er.mmd

# 2. Compact whole-lake map for AI agents
mapkeel map "$DATABASE_URL" --format agent

# 3. Discover cross-schema join edges only
mapkeel edges "$DATABASE_URL" --cross-schema-only --min-coverage 60

# 4. Snapshot & diff schema drift (snapshot vs live DB, or staging vs prod)
mapkeel map "$DATABASE_URL" --snapshot docs/schema.snapshot.json
mapkeel diff docs/schema.snapshot.json "$STAGING_URL" --fail-on-breaking --html diff.html --md diff.md

# 5. Bootstrap ODCS v3.2.0 contracts for a schema
mapkeel init-contracts "$DATABASE_URL" --schema populi --out contracts/ --contract-format odcs

# 6. Install the bundled Agent Skill
mapkeel skill --install .agents/skills
```

---

## Safety Guarantees
- **Strictly read-only:** SQLite opens with `SQLITE_OPEN_READ_ONLY`; PostgreSQL executes exclusively inside `BEGIN TRANSACTION READ ONLY` with `SET LOCAL statement_timeout`.
- **Clean exit codes:** `0` = clean · `1` = `--fail-on-high` anomaly gate tripped · `2` = database, I/O, or config error.

---

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
