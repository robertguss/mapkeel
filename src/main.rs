mod anomalies;
mod diff;
mod discover;
mod error;
mod introspect;
mod model;
mod output;
mod render;
mod skill;

use crate::anomalies::detect_anomalies;
use crate::diff::{DiffOptions, diff_maps};
use crate::discover::{DiscoverOptions, discover_implicit_edges};
use crate::error::{MapkeelError, Result};
use crate::introspect::{DbConn, IntrospectOptions};
use crate::model::{AnomalySeverity, DatabaseMap, SchemaSummary};
use crate::output::{
    OutputFormat, ResolvedFormat, print_diff, print_edges, print_error, print_map,
};
use crate::render::{
    render_diff_html, render_diff_markdown, render_html, render_markdown, render_mermaid,
    write_contracts,
};
use clap::{Parser, Subcommand};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Parser)]
#[command(
    name = "mapkeel",
    version,
    about = "Zero-Java, zero-Graphviz Rust SchemaSpy replacement: database cataloger, inline SVG/Mermaid ER diagrams, implicit cross-schema FK discovery, and agent schema maps."
)]
struct Cli {
    /// Output format: auto (human on TTY, agent when piped), human, agent, or json.
    #[arg(long, global = true, value_enum, default_value_t = OutputFormat::Auto)]
    format: OutputFormat,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Introspect a database, detect anomalies, discover implicit FKs, and generate HTML/SVG/Mermaid/Markdown docs.
    Map {
        /// Database connection URL (`postgres://...` or `sqlite:///path/to.db`).
        #[arg(env = "DATABASE_URL")]
        db: String,
        /// Comma-separated list of schemas to include (defaults to all non-system schemas).
        #[arg(long)]
        schema: Option<String>,
        /// Comma-separated list of schemas to exclude.
        #[arg(long)]
        exclude_schema: Option<String>,
        /// Include SQL views and materialized views in the catalog.
        #[arg(long)]
        views: bool,
        /// Force exact `SELECT COUNT(*)` on every Postgres table (otherwise uses fast reltuples when populated).
        #[arg(long)]
        exact_counts: bool,
        /// Disable live implicit/cross-schema FK discovery.
        #[arg(long)]
        no_discover_fks: bool,
        /// Only discover implicit FKs across different schemas.
        #[arg(long)]
        cross_schema_only: bool,
        /// Minimum key-overlap percentage to report an inferred edge (default 60.0).
        #[arg(long, default_value_t = 60.0)]
        min_coverage: f64,
        /// Max distinct keys sampled per candidate column for implicit FK discovery (default 5000).
        #[arg(long, default_value_t = 5000)]
        sample_limit: usize,
        /// Statement timeout in seconds for read-only PostgreSQL queries (default 30).
        #[arg(long, default_value_t = 30)]
        timeout_secs: u64,
        /// Write a self-contained offline HTML catalog + interactive inline SVG ER diagram.
        #[arg(long)]
        html: Option<PathBuf>,
        /// Write a Mermaid `erDiagram` file.
        #[arg(long)]
        mermaid: Option<PathBuf>,
        /// Write a GitHub-flavored Markdown data dictionary (with embedded Mermaid ER diagram).
        #[arg(long)]
        md: Option<PathBuf>,
        /// Write a JSON catalog snapshot (usable as baseline/candidate for `mapkeel diff`).
        #[arg(long)]
        snapshot: Option<PathBuf>,
        /// Exit with code 1 if any HIGH-severity schema anomaly is found.
        #[arg(long)]
        fail_on_high: bool,
    },

    /// Compare two schema snapshots (JSON) or live databases for breaking drift, column/index/FK changes, and new anomalies.
    Diff {
        /// Baseline snapshot JSON file OR database URL (`postgres://...`, `sqlite:///...`).
        baseline: String,
        /// Candidate snapshot JSON file OR database URL (`postgres://...`, `sqlite:///...`).
        candidate: String,
        /// Comma-separated list of schemas to include when introspecting live DBs.
        #[arg(long)]
        schema: Option<String>,
        /// Comma-separated list of schemas to exclude when introspecting live DBs.
        #[arg(long)]
        exclude_schema: Option<String>,
        /// Include views when introspecting live DBs.
        #[arg(long)]
        views: bool,
        /// Statement timeout in seconds for read-only PostgreSQL queries (default 30).
        #[arg(long, default_value_t = 30)]
        timeout_secs: u64,
        /// Exit 1 if any breaking schema change is detected (dropped table/col, breaking type/nullability/PK change).
        #[arg(long)]
        fail_on_breaking: bool,
        /// Exit 1 if ANY schema change is detected (strict parity check).
        #[arg(long)]
        fail_on_any: bool,
        /// Exit 1 if any new HIGH/MEDIUM schema anomaly appeared since baseline.
        #[arg(long)]
        fail_on_new_anomalies: bool,
        /// Write a self-contained offline HTML schema drift report.
        #[arg(long)]
        html: Option<PathBuf>,
        /// Write a PR-ready Markdown schema diff summary.
        #[arg(long)]
        md: Option<PathBuf>,
    },

    /// Discover implicit & cross-schema join edges by sampling key overlaps (strictly read-only).
    Edges {
        /// Database connection URL (`postgres://...` or `sqlite:///path/to.db`).
        #[arg(env = "DATABASE_URL")]
        db: String,
        /// Comma-separated list of schemas to include.
        #[arg(long)]
        schema: Option<String>,
        /// Comma-separated list of schemas to exclude.
        #[arg(long)]
        exclude_schema: Option<String>,
        /// Only report edges crossing between different schemas.
        #[arg(long)]
        cross_schema_only: bool,
        /// Minimum key-overlap percentage (default 60.0).
        #[arg(long, default_value_t = 60.0)]
        min_coverage: f64,
        /// Max distinct keys sampled per candidate column (default 5000).
        #[arg(long, default_value_t = 5000)]
        sample_limit: usize,
        /// Statement timeout in seconds (default 30).
        #[arg(long, default_value_t = 30)]
        timeout_secs: u64,
    },

    /// Bootstrap datakeel.toml or ODCS v3.2.0 YAML contracts for every table in the database.
    InitContracts {
        /// Database connection URL (`postgres://...` or `sqlite:///path/to.db`).
        #[arg(env = "DATABASE_URL")]
        db: String,
        /// Output directory where `<schema>/<table>.*` contracts will be written.
        #[arg(long)]
        out: PathBuf,
        /// Contract format: `odcs` (ODCS v3.2.0 YAML) or `toml` (datakeel.toml).
        #[arg(long, default_value = "odcs")]
        contract_format: String,
        /// Comma-separated list of schemas to include.
        #[arg(long)]
        schema: Option<String>,
        /// Comma-separated list of schemas to exclude.
        #[arg(long)]
        exclude_schema: Option<String>,
        /// Statement timeout in seconds (default 30).
        #[arg(long, default_value_t = 30)]
        timeout_secs: u64,
    },

    /// Print or install the bundled SKILL.md manual for AI coding & data agents.
    Skill {
        /// Install SKILL.md into `<dir>/mapkeel/SKILL.md`.
        #[arg(long)]
        install: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let fmt = cli.format.resolve();

    match run(cli.command, fmt) {
        Ok(code) => code,
        Err(err) => {
            print_error(&err, fmt);
            ExitCode::from(2)
        }
    }
}

fn split_csv(opt: Option<String>) -> Vec<String> {
    opt.unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn run(cmd: Commands, fmt: ResolvedFormat) -> Result<ExitCode> {
    match cmd {
        Commands::Map {
            db,
            schema,
            exclude_schema,
            views,
            exact_counts,
            no_discover_fks,
            cross_schema_only,
            min_coverage,
            sample_limit,
            timeout_secs,
            html: html_out,
            mermaid: mmd_out,
            md: md_out,
            snapshot: snap_out,
            fail_on_high,
        } => {
            let mut conn = DbConn::open(&db, timeout_secs)?;
            let i_opts = IntrospectOptions {
                include_schemas: split_csv(schema),
                exclude_schemas: split_csv(exclude_schema),
                include_views: views,
                exact_counts,
            };
            let (tables, fks) = conn.introspect(&i_opts)?;

            let inferred_edges = if no_discover_fks {
                Vec::new()
            } else {
                let d_opts = DiscoverOptions {
                    min_coverage,
                    sample_limit,
                    cross_schema_only,
                };
                discover_implicit_edges(&mut conn, &tables, &fks, &d_opts)?
            };

            let anomalies = detect_anomalies(&tables, &fks, &inferred_edges);
            let db_map = build_database_map(
                conn.db_name().to_string(),
                conn.engine().to_string(),
                tables,
                fks,
                inferred_edges,
                anomalies,
            );

            if let Some(p) = html_out {
                let content = render_html(&db_map);
                std::fs::write(&p, content)
                    .map_err(|e| MapkeelError::io(e, &p.display().to_string()))?;
                eprintln!("Wrote HTML catalog + SVG ER diagram to {}", p.display());
            }
            if let Some(p) = mmd_out {
                let content = render_mermaid(&db_map);
                std::fs::write(&p, content)
                    .map_err(|e| MapkeelError::io(e, &p.display().to_string()))?;
                eprintln!("Wrote Mermaid ER diagram to {}", p.display());
            }
            if let Some(p) = md_out {
                let content = render_markdown(&db_map);
                std::fs::write(&p, content)
                    .map_err(|e| MapkeelError::io(e, &p.display().to_string()))?;
                eprintln!("Wrote Markdown data dictionary to {}", p.display());
            }
            if let Some(p) = snap_out {
                let content = serde_json::to_string_pretty(&db_map).unwrap_or_default();
                std::fs::write(&p, content)
                    .map_err(|e| MapkeelError::io(e, &p.display().to_string()))?;
                eprintln!("Wrote JSON schema snapshot to {}", p.display());
            }

            print_map(&db_map, fmt);

            if fail_on_high && db_map.high_anomaly_count > 0 {
                return Ok(ExitCode::from(1));
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Diff {
            baseline,
            candidate,
            schema,
            exclude_schema,
            views,
            timeout_secs,
            fail_on_breaking,
            fail_on_any,
            fail_on_new_anomalies,
            html: html_out,
            md: md_out,
        } => {
            let i_opts = IntrospectOptions {
                include_schemas: split_csv(schema),
                exclude_schemas: split_csv(exclude_schema),
                include_views: views,
                exact_counts: false,
            };
            let base_map = load_or_introspect(&baseline, &i_opts, timeout_secs)?;
            let cand_map = load_or_introspect(&candidate, &i_opts, timeout_secs)?;

            let d_opts = DiffOptions {
                fail_on_breaking,
                fail_on_any,
                fail_on_new_anomalies,
            };
            let report = diff_maps(&base_map, &cand_map, &d_opts);

            if let Some(p) = html_out {
                let content = render_diff_html(&report);
                std::fs::write(&p, content)
                    .map_err(|e| MapkeelError::io(e, &p.display().to_string()))?;
                eprintln!("Wrote HTML schema diff report to {}", p.display());
            }
            if let Some(p) = md_out {
                let content = render_diff_markdown(&report);
                std::fs::write(&p, content)
                    .map_err(|e| MapkeelError::io(e, &p.display().to_string()))?;
                eprintln!("Wrote Markdown schema diff to {}", p.display());
            }

            print_diff(&report, fmt);
            Ok(if report.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }

        Commands::Edges {
            db,
            schema,
            exclude_schema,
            cross_schema_only,
            min_coverage,
            sample_limit,
            timeout_secs,
        } => {
            let mut conn = DbConn::open(&db, timeout_secs)?;
            let i_opts = IntrospectOptions {
                include_schemas: split_csv(schema),
                exclude_schemas: split_csv(exclude_schema),
                include_views: false,
                exact_counts: false,
            };
            let (tables, fks) = conn.introspect(&i_opts)?;
            let d_opts = DiscoverOptions {
                min_coverage,
                sample_limit,
                cross_schema_only,
            };
            let edges = discover_implicit_edges(&mut conn, &tables, &fks, &d_opts)?;
            print_edges(&edges, fmt);
            Ok(ExitCode::SUCCESS)
        }

        Commands::InitContracts {
            db,
            out,
            contract_format,
            schema,
            exclude_schema,
            timeout_secs,
        } => {
            let mut conn = DbConn::open(&db, timeout_secs)?;
            let i_opts = IntrospectOptions {
                include_schemas: split_csv(schema),
                exclude_schemas: split_csv(exclude_schema),
                include_views: false,
                exact_counts: false,
            };
            let (tables, fks) = conn.introspect(&i_opts)?;
            let db_map = build_database_map(
                conn.db_name().to_string(),
                conn.engine().to_string(),
                tables,
                fks,
                Vec::new(),
                Vec::new(),
            );
            let files = write_contracts(&db_map, &out, &contract_format)?;
            match fmt {
                ResolvedFormat::Json => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "format": contract_format,
                            "count": files.len(),
                            "files": files
                        }))
                        .unwrap_or_else(|_| "{}".to_string())
                    );
                }
                ResolvedFormat::Agent => {
                    println!(
                        "status: OK | format: {} | contracts_written: {}",
                        contract_format,
                        files.len()
                    );
                    for f in &files {
                        println!("  - {f}");
                    }
                }
                ResolvedFormat::Human => {
                    println!(
                        "Generated {} {} contract(s) in {}",
                        files.len(),
                        contract_format,
                        out.display()
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }

        Commands::Skill { install } => {
            if let Some(dir) = install {
                let path = skill::install_skill(&dir)?;
                match fmt {
                    ResolvedFormat::Json => {
                        println!("{}", serde_json::json!({ "ok": true, "installed": path }));
                    }
                    _ => println!("Installed mapkeel SKILL.md -> {path}"),
                }
            } else {
                print!("{}", skill::SKILL_MD);
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn load_or_introspect(
    spec: &str,
    i_opts: &IntrospectOptions,
    timeout_secs: u64,
) -> Result<DatabaseMap> {
    if spec.ends_with(".json") && std::path::Path::new(spec).is_file() {
        let raw = std::fs::read_to_string(spec).map_err(|e| MapkeelError::io(e, spec))?;
        return serde_json::from_str(&raw).map_err(|e| {
            MapkeelError::config(
                format!("Invalid mapkeel JSON snapshot `{spec}`: {e}"),
                "Generate a valid snapshot via `mapkeel map <db> --snapshot baseline.json`.",
            )
        });
    }
    let mut conn = DbConn::open(spec, timeout_secs)?;
    let (tables, fks) = conn.introspect(i_opts)?;
    let anomalies = detect_anomalies(&tables, &fks, &[]);
    Ok(build_database_map(
        conn.db_name().to_string(),
        conn.engine().to_string(),
        tables,
        fks,
        Vec::new(),
        anomalies,
    ))
}

fn build_database_map(
    database: String,
    engine: String,
    tables: Vec<crate::model::TableInfo>,
    foreign_keys: Vec<crate::model::ForeignKeyEdge>,
    inferred_edges: Vec<crate::model::InferredEdge>,
    anomalies: Vec<crate::model::SchemaAnomaly>,
) -> DatabaseMap {
    let mut schema_agg: BTreeMap<String, (usize, usize, i64)> = BTreeMap::new();
    let mut table_count = 0usize;
    let mut view_count = 0usize;
    let mut total_columns = 0usize;
    let mut total_rows = 0i64;

    for t in &tables {
        total_columns += t.columns.len();
        total_rows += t.row_count;
        let entry = schema_agg.entry(t.schema.clone()).or_insert((0, 0, 0));
        if t.kind == "table" {
            table_count += 1;
            entry.0 += 1;
        } else {
            view_count += 1;
            entry.1 += 1;
        }
        entry.2 += t.row_count;
    }

    let schemas: Vec<SchemaSummary> = schema_agg
        .into_iter()
        .map(|(name, (tc, vc, rows))| SchemaSummary {
            name,
            table_count: tc,
            view_count: vc,
            total_rows: rows,
        })
        .collect();

    let high_anomaly_count = anomalies
        .iter()
        .filter(|a| a.severity == AnomalySeverity::High)
        .count();

    DatabaseMap {
        database,
        engine,
        schema_count: schemas.len(),
        table_count,
        view_count,
        total_columns,
        total_rows,
        declared_fk_count: foreign_keys.len(),
        inferred_edge_count: inferred_edges.len(),
        high_anomaly_count,
        schemas,
        tables,
        foreign_keys,
        inferred_edges,
        anomalies,
    }
}
