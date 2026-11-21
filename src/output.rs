use crate::diff::SchemaDiffReport;
use crate::error::MapkeelError;
use crate::model::{AnomalySeverity, DatabaseMap, InferredEdge};
use clap::ValueEnum;
use owo_colors::OwoColorize;
use std::io::IsTerminal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Auto,
    Human,
    Agent,
    Json,
}

impl OutputFormat {
    pub fn resolve(self) -> ResolvedFormat {
        match self {
            Self::Auto => {
                if std::io::stdout().is_terminal() {
                    ResolvedFormat::Human
                } else {
                    ResolvedFormat::Agent
                }
            }
            Self::Human => ResolvedFormat::Human,
            Self::Agent => ResolvedFormat::Agent,
            Self::Json => ResolvedFormat::Json,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedFormat {
    Human,
    Agent,
    Json,
}

pub fn print_error(err: &MapkeelError, fmt: ResolvedFormat) {
    match fmt {
        ResolvedFormat::Json => {
            let env = err.to_envelope();
            println!(
                "{}",
                serde_json::to_string_pretty(&env).unwrap_or_else(|_| "{}".to_string())
            );
        }
        ResolvedFormat::Agent => {
            let env = err.to_envelope();
            println!("status: ERROR");
            println!("code: {}", env.code);
            println!("message: {}", env.message);
            println!("fix_hint: {}", env.fix_hint);
            println!("retryable: {}", env.retryable);
        }
        ResolvedFormat::Human => {
            eprintln!("{} [{}] {}", "error:".red().bold(), err.code(), err);
            eprintln!("{} {}", "hint:".cyan().bold(), err.fix_hint());
        }
    }
}

pub fn print_map(m: &DatabaseMap, fmt: ResolvedFormat) {
    match fmt {
        ResolvedFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(m).unwrap_or_else(|_| "{}".to_string())
            );
        }
        ResolvedFormat::Agent => {
            println!(
                "database: {} ({}) | schemas: {} | tables: {} | views: {} | rows: {} | declared_fks: {} | inferred_edges: {} | high_anomalies: {}",
                m.database,
                m.engine,
                m.schema_count,
                m.table_count,
                m.view_count,
                m.total_rows,
                m.declared_fk_count,
                m.inferred_edge_count,
                m.high_anomaly_count
            );
            println!("tables:");
            for t in &m.tables {
                let pk = if t.primary_key.is_empty() {
                    "NONE".to_string()
                } else {
                    t.primary_key.join(",")
                };
                let cols_preview: Vec<String> = t
                    .columns
                    .iter()
                    .take(8)
                    .map(|c| format!("{}:{}", c.name, c.data_type))
                    .collect();
                let more = if t.columns.len() > 8 {
                    format!(", +{}", t.columns.len() - 8)
                } else {
                    String::new()
                };
                println!(
                    "  - {} [{}] rows={} pk=[{}] cols=[{}{more}]",
                    t.qualified_name,
                    t.kind,
                    t.row_count,
                    pk,
                    cols_preview.join(", ")
                );
            }
            if !m.foreign_keys.is_empty() {
                println!("declared_fks ({}):", m.foreign_keys.len());
                for fk in &m.foreign_keys {
                    println!(
                        "  - {}.{} -> {}.{}",
                        fk.source_qualified(),
                        fk.from_column,
                        fk.target_qualified(),
                        fk.to_column
                    );
                }
            }
            if !m.inferred_edges.is_empty() {
                println!("inferred_edges ({}):", m.inferred_edges.len());
                for e in &m.inferred_edges {
                    let norm = e
                        .needs_normalization
                        .as_deref()
                        .map(|n| format!(" norm={n}"))
                        .unwrap_or_default();
                    println!(
                        "  - {}.{} -> {}.{} ({:.1}% {} {}{norm}) | sql: {}",
                        e.source_qualified(),
                        e.from_column,
                        e.target_qualified(),
                        e.to_column,
                        e.match_pct,
                        e.cardinality,
                        e.confidence,
                        e.sql_join_hint
                    );
                }
            }
            if !m.anomalies.is_empty() {
                println!("anomalies ({}):", m.anomalies.len());
                for a in m.anomalies.iter().take(15) {
                    println!(
                        "  - [{:?}:{}] {} | fix: {}",
                        a.severity, a.code, a.message, a.fix_hint
                    );
                }
            }
        }
        ResolvedFormat::Human => {
            println!(
                "{} {} ({})",
                "⚓ mapkeel".cyan().bold(),
                m.database.bold(),
                m.engine
            );
            println!(
                "   Schemas: {}  |  Tables: {}  |  Views: {}  |  Rows: {}  |  Declared FKs: {}  |  Inferred Edges: {}",
                m.schema_count,
                m.table_count.to_string().bold(),
                m.view_count,
                m.total_rows,
                m.declared_fk_count,
                m.inferred_edge_count.to_string().yellow().bold()
            );

            println!("\n{}", "Tables & Views:".bold());
            for t in &m.tables {
                let pk = if t.primary_key.is_empty() {
                    "NO PK".red().to_string()
                } else {
                    format!("PK({})", t.primary_key.join(","))
                        .green()
                        .to_string()
                };
                println!(
                    "  {:<32} {:<7} {:>9} rows  {:>3} cols  {}",
                    t.qualified_name.bold(),
                    t.kind.dimmed(),
                    t.row_count,
                    t.columns.len(),
                    pk
                );
            }

            if !m.foreign_keys.is_empty() {
                println!("\n{}", "Declared Foreign Keys:".bold());
                for fk in &m.foreign_keys {
                    println!(
                        "  {}.{}  ──▶  {}.{}",
                        fk.source_qualified(),
                        fk.from_column.cyan(),
                        fk.target_qualified(),
                        fk.to_column.green()
                    );
                }
            }

            if !m.inferred_edges.is_empty() {
                println!("\n{}", "Discovered Implicit Edges:".yellow().bold());
                for e in &m.inferred_edges {
                    let norm = e
                        .needs_normalization
                        .as_deref()
                        .map(|n| format!(" [NORM: {n}]").red().to_string())
                        .unwrap_or_default();
                    println!(
                        "  {}.{}  ┈▶  {}.{}  ({:.1}%, {}){norm}",
                        e.source_qualified(),
                        e.from_column.yellow(),
                        e.target_qualified(),
                        e.to_column.green(),
                        e.match_pct,
                        e.cardinality
                    );
                }
            }

            if !m.anomalies.is_empty() {
                println!("\n{}", "Schema Anomalies:".bold());
                for a in &m.anomalies {
                    let tag = match a.severity {
                        AnomalySeverity::High => {
                            format!("[HIGH:{}]", a.code).red().bold().to_string()
                        }
                        AnomalySeverity::Medium => {
                            format!("[WARN:{}]", a.code).yellow().bold().to_string()
                        }
                        AnomalySeverity::Info => format!("[INFO:{}]", a.code).cyan().to_string(),
                    };
                    println!("  {tag} {}", a.message);
                }
            }
        }
    }
}

pub fn print_edges(edges: &[InferredEdge], fmt: ResolvedFormat) {
    match fmt {
        ResolvedFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(edges).unwrap_or_else(|_| "[]".to_string())
            );
        }
        ResolvedFormat::Agent => {
            println!("discovered_edges: {}", edges.len());
            for e in edges {
                let norm = e
                    .needs_normalization
                    .as_deref()
                    .map(|n| format!(" norm={n}"))
                    .unwrap_or_default();
                println!(
                    "  - {}.{} -> {}.{} ({:.1}% {} {}{norm}) | sql: {}",
                    e.source_qualified(),
                    e.from_column,
                    e.target_qualified(),
                    e.to_column,
                    e.match_pct,
                    e.cardinality,
                    e.confidence,
                    e.sql_join_hint
                );
            }
        }
        ResolvedFormat::Human => {
            println!(
                "{} discovered {} implicit relationship(s)",
                "⚓ mapkeel edges".cyan().bold(),
                edges.len().to_string().bold()
            );
            for e in edges {
                let norm = e
                    .needs_normalization
                    .as_deref()
                    .map(|n| format!(" [NORM: {n}]").red().to_string())
                    .unwrap_or_default();
                println!(
                    "  {}.{}  ┈▶  {}.{}  ({:.1}% · {} · {}){norm}",
                    e.source_qualified().bold(),
                    e.from_column.yellow(),
                    e.target_qualified().bold(),
                    e.to_column.green(),
                    e.match_pct,
                    e.cardinality,
                    e.confidence
                );
                println!("     {}", e.sql_join_hint.dimmed());
            }
        }
    }
}

pub fn print_diff(r: &SchemaDiffReport, fmt: ResolvedFormat) {
    match fmt {
        ResolvedFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(r).unwrap_or_else(|_| "{}".to_string())
            );
        }
        ResolvedFormat::Agent => {
            println!(
                "verdict: {} | ok: {} | baseline: {} -> candidate: {} | changes: {} | breaking: {} | new_anomalies: {}",
                r.verdict,
                r.ok,
                r.baseline_db,
                r.candidate_db,
                r.total_changes,
                r.breaking_count,
                r.new_anomalies.len()
            );
            println!(
                "summary: tables(+{}/-{}) cols(+{}/-{}/~{}) idx(+{}/-{}) fks(+{}/-{})",
                r.added_tables.len(),
                r.removed_tables.len(),
                r.added_columns.len(),
                r.removed_columns.len(),
                r.modified_columns.len(),
                r.added_indexes.len(),
                r.removed_indexes.len(),
                r.added_fks.len(),
                r.removed_fks.len()
            );
            if !r.changes.is_empty() {
                println!("changes:");
                for c in r.changes.iter().take(20) {
                    let brk = if c.breaking { "BREAKING " } else { "" };
                    println!("  - [{brk}{}] {} | fix: {}", c.code, c.message, c.fix_hint);
                }
            }
            if !r.new_anomalies.is_empty() {
                println!("new_anomalies:");
                for a in &r.new_anomalies {
                    println!("  - [{:?}:{}] {}", a.severity, a.code, a.message);
                }
            }
            for f in &r.failures {
                println!("failure: {f}");
            }
        }
        ResolvedFormat::Human => {
            let badge = match r.verdict.as_str() {
                "FAIL" | "BREAKING" => r.verdict.red().bold().to_string(),
                "COMPATIBLE" => r.verdict.yellow().bold().to_string(),
                _ => r.verdict.green().bold().to_string(),
            };
            println!(
                "{} {} → {}  [{}]",
                "⚓ mapkeel diff".cyan().bold(),
                r.baseline_db.bold(),
                r.candidate_db.bold(),
                badge
            );
            println!(
                "   Tables: +{} / -{}  |  Columns: +{} / -{} / ~{}  |  Indexes: +{} / -{}  |  FKs: +{} / -{}  |  Breaking: {}",
                r.added_tables.len(),
                r.removed_tables.len(),
                r.added_columns.len(),
                r.removed_columns.len(),
                r.modified_columns.len(),
                r.added_indexes.len(),
                r.removed_indexes.len(),
                r.added_fks.len(),
                r.removed_fks.len(),
                r.breaking_count
            );
            if !r.changes.is_empty() {
                println!("\n{}", "Schema Changes:".bold());
                for c in &r.changes {
                    let tag = if c.breaking {
                        format!("[BREAKING:{}]", c.code).red().bold().to_string()
                    } else if c.severity == "medium" {
                        format!("[WARN:{}]", c.code).yellow().bold().to_string()
                    } else {
                        format!("[INFO:{}]", c.code).cyan().to_string()
                    };
                    println!("  {tag} {}", c.message);
                }
            }
            if !r.new_anomalies.is_empty() {
                println!("\n{}", "Newly Introduced Anomalies:".yellow().bold());
                for a in &r.new_anomalies {
                    println!("  ⚠ [{}] {}", a.code, a.message);
                }
            }
            if !r.failures.is_empty() {
                println!("\n{}", "CI Gate Failures:".red().bold());
                for f in &r.failures {
                    println!("  ✖ {f}");
                }
            }
        }
    }
}
