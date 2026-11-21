use crate::error::{MapkeelError, Result};
use std::path::Path;

pub const SKILL_MD: &str = r#"---
name: mapkeel
description: Zero-Java, zero-Graphviz Rust SchemaSpy replacement for database cartography, inline SVG & Mermaid ER diagrams, schema anomaly detection, and automatic implicit cross-schema FK discovery (DX + AX). Run at the start of any database/data-lake session to map all tables and join paths.
---

# mapkeel — Database Cartography & Implicit FK Discovery Skill

## Identity & Guarantees
- **Strictly read-only:** SQLite opens in `SQLITE_OPEN_READ_ONLY` mode; PostgreSQL always executes inside `BEGIN TRANSACTION READ ONLY` with `SET LOCAL statement_timeout`.
- **Zero external dependencies:** No JVM, no JDBC jars, no Graphviz `dot` binary.
- **Output contract:** Always pass `--format agent` (or `--format json`) when calling from an agent. `stdout` is pure data; `stderr` carries file-write notices only.
- **Exit codes:** `0` = clean · `1` = `--fail-on-high` schema anomaly threshold breached · `2` = DB/I/O/config error.

## Recommended Agent Workflow
1. **Orient on an entire database or data lake in one call** (instead of dozens of `information_schema` queries):
   ```bash
   mapkeel map "$DATABASE_URL" --schema populi,canvas --format agent
   ```
   You immediately get every table, row count, PK, declared FK, **discovered cross-schema join edges** (including `needs_normalization` flags like `strip_leading_zeros`), and schema anomalies.
2. **Generate browsable human documentation + ER diagrams:**
   ```bash
   mapkeel map "$DATABASE_URL" --html docs/catalog.html --md docs/schema.md --mermaid docs/er.mmd
   ```
3. **Focus strictly on cross-schema join discovery:**
   ```bash
   mapkeel edges "$DATABASE_URL" --cross-schema-only --min-coverage 60 --format agent
   ```
4. **Bootstrap data contracts for an entire schema:**
   ```bash
   mapkeel init-contracts "$DATABASE_URL" --schema populi --out contracts/ --contract-format odcs
   ```

## Command Matrix
| Command | Purpose | Key Flags |
|---|---|---|
| `mapkeel map <db>` | Full catalog, anomalies, implicit FK discovery, HTML/SVG ER, Mermaid, Markdown, JSON snapshot | `--schema`, `--exclude-schema`, `--views`, `--no-discover-fks`, `--min-coverage`, `--html`, `--md`, `--mermaid`, `--snapshot <out.json>`, `--fail-on-high` |
| `mapkeel diff <base> <cand>` | Compare two JSON snapshots or live DBs for breaking schema drift & new anomalies | `--schema`, `--views`, `--fail-on-breaking`, `--fail-on-any`, `--fail-on-new-anomalies`, `--html`, `--md` |
| `mapkeel edges <db>` | Focused implicit / cross-schema join edge discovery | `--schema`, `--cross-schema-only`, `--min-coverage`, `--sample-limit` |
| `mapkeel init-contracts <db>` | Generate `datakeel.toml` or ODCS v3.2.0 YAML contracts per table | `--out <dir>`, `--contract-format toml\|odcs`, `--schema` |
| `mapkeel skill` | Print or install this `SKILL.md` | `--install <dir>` |
"#;

pub fn install_skill(dir: &Path) -> Result<String> {
    let target_dir = dir.join("mapkeel");
    std::fs::create_dir_all(&target_dir)
        .map_err(|e| MapkeelError::io(e, &target_dir.display().to_string()))?;
    let target_file = target_dir.join("SKILL.md");
    std::fs::write(&target_file, SKILL_MD)
        .map_err(|e| MapkeelError::io(e, &target_file.display().to_string()))?;
    Ok(target_file.display().to_string())
}
