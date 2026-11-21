use crate::model::{AnomalySeverity, ColumnInfo, DatabaseMap, SchemaAnomaly, TableInfo};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Serialize)]
pub struct SchemaChange {
    pub code: String,
    pub breaking: bool,
    pub severity: String, // "high" | "medium" | "info"
    pub table: String,
    pub column: Option<String>,
    pub message: String,
    pub fix_hint: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColumnMod {
    pub table: String,
    pub column: String,
    pub changes: Vec<String>,
    pub breaking: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SchemaDiffReport {
    pub ok: bool,
    pub verdict: String, // "IDENTICAL" | "COMPATIBLE" | "BREAKING" | "FAIL"
    pub baseline_db: String,
    pub candidate_db: String,
    pub added_tables: Vec<String>,
    pub removed_tables: Vec<String>,
    pub added_columns: Vec<String>,
    pub removed_columns: Vec<String>,
    pub modified_columns: Vec<ColumnMod>,
    pub added_indexes: Vec<String>,
    pub removed_indexes: Vec<String>,
    pub added_fks: Vec<String>,
    pub removed_fks: Vec<String>,
    pub new_anomalies: Vec<SchemaAnomaly>,
    pub resolved_anomalies: Vec<SchemaAnomaly>,
    pub breaking_count: usize,
    pub total_changes: usize,
    pub changes: Vec<SchemaChange>,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DiffOptions {
    pub fail_on_breaking: bool,
    pub fail_on_any: bool,
    pub fail_on_new_anomalies: bool,
}

pub fn diff_maps(
    baseline: &DatabaseMap,
    candidate: &DatabaseMap,
    opts: &DiffOptions,
) -> SchemaDiffReport {
    let base_tables: BTreeMap<&str, &TableInfo> = baseline
        .tables
        .iter()
        .map(|t| (t.qualified_name.as_str(), t))
        .collect();
    let cand_tables: BTreeMap<&str, &TableInfo> = candidate
        .tables
        .iter()
        .map(|t| (t.qualified_name.as_str(), t))
        .collect();

    let mut added_tables = Vec::new();
    let mut removed_tables = Vec::new();
    let mut added_columns = Vec::new();
    let mut removed_columns = Vec::new();
    let mut modified_columns = Vec::new();
    let mut added_indexes = Vec::new();
    let mut removed_indexes = Vec::new();
    let mut changes = Vec::new();

    for (&qname, ctbl) in &cand_tables {
        if !base_tables.contains_key(qname) {
            added_tables.push(qname.to_string());
            changes.push(SchemaChange {
                code: "D001_TABLE_ADDED".to_string(),
                breaking: false,
                severity: "info".to_string(),
                table: qname.to_string(),
                column: None,
                message: format!(
                    "Added {} `{qname}` ({} columns, {} rows).",
                    ctbl.kind,
                    ctbl.columns.len(),
                    ctbl.row_count
                ),
                fix_hint: "Add contracts/tests if this new table feeds downstream analytics."
                    .to_string(),
            });
        }
    }

    for (&qname, btbl) in &base_tables {
        let Some(ctbl) = cand_tables.get(qname) else {
            removed_tables.push(qname.to_string());
            changes.push(SchemaChange {
                code: "D002_TABLE_REMOVED".to_string(),
                breaking: true,
                severity: "high".to_string(),
                table: qname.to_string(),
                column: None,
                message: format!("Dropped {} `{qname}` (was {} rows).", btbl.kind, btbl.row_count),
                fix_hint: "Run `sqlkeel lineage` to verify no views or queries still reference this table.".to_string(),
            });
            continue;
        };

        // Primary key changes
        if btbl.primary_key != ctbl.primary_key {
            let breaking = !btbl.primary_key.is_empty();
            changes.push(SchemaChange {
                code: "D003_PRIMARY_KEY_CHANGED".to_string(),
                breaking,
                severity: if breaking { "high" } else { "info" }.to_string(),
                table: qname.to_string(),
                column: None,
                message: format!(
                    "Primary key on `{qname}` changed: [{}] -> [{}].",
                    btbl.primary_key.join(", "),
                    ctbl.primary_key.join(", ")
                ),
                fix_hint: "Verify ON CONFLICT / upsert keys and downstream join grain.".to_string(),
            });
        }

        // Columns diff
        let base_cols: HashMap<&str, &ColumnInfo> =
            btbl.columns.iter().map(|c| (c.name.as_str(), c)).collect();
        let cand_cols: HashMap<&str, &ColumnInfo> =
            ctbl.columns.iter().map(|c| (c.name.as_str(), c)).collect();

        for ccol in &ctbl.columns {
            if !base_cols.contains_key(ccol.name.as_str()) {
                let label = format!("{qname}.{}", ccol.name);
                added_columns.push(label.clone());
                let breaking = !ccol.nullable && ccol.default_expr.is_none();
                changes.push(SchemaChange {
                    code: "D004_COLUMN_ADDED".to_string(),
                    breaking,
                    severity: if breaking { "high" } else { "info" }.to_string(),
                    table: qname.to_string(),
                    column: Some(ccol.name.clone()),
                    message: format!(
                        "Added column `{label}` ({}{}).",
                        ccol.data_type,
                        if breaking {
                            ", NOT NULL without DEFAULT"
                        } else {
                            ""
                        }
                    ),
                    fix_hint: if breaking {
                        "Adding a NOT NULL column without DEFAULT breaks existing writers/loaders."
                            .to_string()
                    } else {
                        "Update data contracts if downstream models need this column.".to_string()
                    },
                });
            }
        }

        for bcol in &btbl.columns {
            let label = format!("{qname}.{}", bcol.name);
            let Some(ccol) = cand_cols.get(bcol.name.as_str()) else {
                removed_columns.push(label.clone());
                changes.push(SchemaChange {
                    code: "D005_COLUMN_REMOVED".to_string(),
                    breaking: true,
                    severity: "high".to_string(),
                    table: qname.to_string(),
                    column: Some(bcol.name.clone()),
                    message: format!("Dropped column `{label}` (was {}).", bcol.data_type),
                    fix_hint: format!(
                        "Trace downstream impact with `sqlkeel lineage --column {label}`."
                    ),
                });
                continue;
            };

            let mut mod_notes = Vec::new();
            let mut is_breaking = false;

            if !types_equivalent(&bcol.data_type, &ccol.data_type) {
                let widening = is_safe_widening(&bcol.data_type, &ccol.data_type);
                if !widening {
                    is_breaking = true;
                }
                mod_notes.push(format!(
                    "type: {} -> {}{}",
                    bcol.data_type,
                    ccol.data_type,
                    if widening { " (safe widening)" } else { "" }
                ));
            }
            if bcol.nullable != ccol.nullable {
                if bcol.nullable && !ccol.nullable {
                    is_breaking = true;
                    mod_notes.push("nullability: NULL -> NOT NULL".to_string());
                } else {
                    mod_notes.push("nullability: NOT NULL -> NULL".to_string());
                }
            }
            if bcol.default_expr != ccol.default_expr {
                mod_notes.push(format!(
                    "default: {} -> {}",
                    bcol.default_expr.as_deref().unwrap_or("none"),
                    ccol.default_expr.as_deref().unwrap_or("none")
                ));
            }

            if !mod_notes.is_empty() {
                modified_columns.push(ColumnMod {
                    table: qname.to_string(),
                    column: bcol.name.clone(),
                    changes: mod_notes.clone(),
                    breaking: is_breaking,
                });
                changes.push(SchemaChange {
                    code: "D006_COLUMN_MODIFIED".to_string(),
                    breaking: is_breaking,
                    severity: if is_breaking { "high" } else { "medium" }.to_string(),
                    table: qname.to_string(),
                    column: Some(bcol.name.clone()),
                    message: format!("Modified `{label}`: {}.", mod_notes.join("; ")),
                    fix_hint: "Verify casts, joins, and contract expectations on this column."
                        .to_string(),
                });
            }
        }

        // Index diff (by column signature so renamed equivalent indexes aren't noisy)
        let base_idx: HashSet<String> = btbl
            .indexes
            .iter()
            .map(|i| {
                format!(
                    "{}({})",
                    if i.unique { "UQ" } else { "IX" },
                    i.columns.join(",")
                )
            })
            .collect();
        let cand_idx: HashSet<String> = ctbl
            .indexes
            .iter()
            .map(|i| {
                format!(
                    "{}({})",
                    if i.unique { "UQ" } else { "IX" },
                    i.columns.join(",")
                )
            })
            .collect();
        for sig in cand_idx.difference(&base_idx) {
            let label = format!("{qname} {sig}");
            added_indexes.push(label.clone());
            changes.push(SchemaChange {
                code: "D007_INDEX_ADDED".to_string(),
                breaking: false,
                severity: "info".to_string(),
                table: qname.to_string(),
                column: None,
                message: format!("Added index `{label}`."),
                fix_hint: "No action required.".to_string(),
            });
        }
        for sig in base_idx.difference(&cand_idx) {
            let label = format!("{qname} {sig}");
            removed_indexes.push(label.clone());
            changes.push(SchemaChange {
                code: "D008_INDEX_REMOVED".to_string(),
                breaking: false,
                severity: "medium".to_string(),
                table: qname.to_string(),
                column: None,
                message: format!("Dropped index `{label}`."),
                fix_hint: "Confirm query performance and FK lookups won't regress.".to_string(),
            });
        }
    }

    // Foreign keys diff
    let base_fks: HashSet<String> = baseline
        .foreign_keys
        .iter()
        .map(|f| {
            format!(
                "{}.{} -> {}.{}",
                f.source_qualified(),
                f.from_column,
                f.target_qualified(),
                f.to_column
            )
        })
        .collect();
    let cand_fks: HashSet<String> = candidate
        .foreign_keys
        .iter()
        .map(|f| {
            format!(
                "{}.{} -> {}.{}",
                f.source_qualified(),
                f.from_column,
                f.target_qualified(),
                f.to_column
            )
        })
        .collect();
    let mut added_fks: Vec<String> = cand_fks.difference(&base_fks).cloned().collect();
    let mut removed_fks: Vec<String> = base_fks.difference(&cand_fks).cloned().collect();
    added_fks.sort();
    removed_fks.sort();
    for fk in &added_fks {
        changes.push(SchemaChange {
            code: "D009_FK_ADDED".to_string(),
            breaking: false,
            severity: "info".to_string(),
            table: fk.split('.').take(2).collect::<Vec<_>>().join("."),
            column: None,
            message: format!("Added foreign key `{fk}`."),
            fix_hint: "Ensure supporting index exists on the referencing column.".to_string(),
        });
    }
    for fk in &removed_fks {
        changes.push(SchemaChange {
            code: "D010_FK_REMOVED".to_string(),
            breaking: false,
            severity: "medium".to_string(),
            table: fk.split('.').take(2).collect::<Vec<_>>().join("."),
            column: None,
            message: format!("Dropped foreign key `{fk}`."),
            fix_hint: "Verify referential integrity is still enforced upstream or via datakeel."
                .to_string(),
        });
    }

    // Schema anomalies delta
    let anom_key = |a: &SchemaAnomaly| {
        format!(
            "{}|{}|{}",
            a.code,
            a.table,
            a.column.as_deref().unwrap_or("")
        )
    };
    let base_anoms: HashSet<String> = baseline.anomalies.iter().map(anom_key).collect();
    let cand_anoms: HashSet<String> = candidate.anomalies.iter().map(anom_key).collect();

    let new_anomalies: Vec<SchemaAnomaly> = candidate
        .anomalies
        .iter()
        .filter(|a| !base_anoms.contains(&anom_key(a)))
        .cloned()
        .collect();
    let resolved_anomalies: Vec<SchemaAnomaly> = baseline
        .anomalies
        .iter()
        .filter(|a| !cand_anoms.contains(&anom_key(a)))
        .cloned()
        .collect();

    added_tables.sort();
    removed_tables.sort();
    added_columns.sort();
    removed_columns.sort();
    added_indexes.sort();
    removed_indexes.sort();

    changes.sort_by(|a, b| {
        b.breaking
            .cmp(&a.breaking)
            .then_with(|| a.table.cmp(&b.table))
            .then_with(|| a.code.cmp(&b.code))
    });

    let breaking_count = changes.iter().filter(|c| c.breaking).count();
    let total_changes = changes.len();

    let mut failures = Vec::new();
    if opts.fail_on_breaking && breaking_count > 0 {
        failures.push(format!(
            "{breaking_count} breaking schema change(s) detected under --fail-on-breaking"
        ));
    }
    if opts.fail_on_any && total_changes > 0 {
        failures.push(format!(
            "{total_changes} schema change(s) detected under --fail-on-any"
        ));
    }
    let new_non_info_anoms = new_anomalies
        .iter()
        .filter(|a| a.severity != AnomalySeverity::Info)
        .count();
    if opts.fail_on_new_anomalies && new_non_info_anoms > 0 {
        failures.push(format!(
            "{new_non_info_anoms} new high/medium schema anomaly(s) introduced under --fail-on-new-anomalies"
        ));
    }

    let verdict = if !failures.is_empty() {
        "FAIL"
    } else if breaking_count > 0 {
        "BREAKING"
    } else if total_changes > 0 {
        "COMPATIBLE"
    } else {
        "IDENTICAL"
    }
    .to_string();

    SchemaDiffReport {
        ok: failures.is_empty(),
        verdict,
        baseline_db: baseline.database.clone(),
        candidate_db: candidate.database.clone(),
        added_tables,
        removed_tables,
        added_columns,
        removed_columns,
        modified_columns,
        added_indexes,
        removed_indexes,
        added_fks,
        removed_fks,
        new_anomalies,
        resolved_anomalies,
        breaking_count,
        total_changes,
        changes,
        failures,
    }
}

fn types_equivalent(a: &str, b: &str) -> bool {
    normalize_type(a) == normalize_type(b)
}

fn normalize_type(s: &str) -> String {
    let low = s.trim().to_ascii_lowercase();
    match low.as_str() {
        "int" | "int4" | "integer" | "serial" => "integer".to_string(),
        "int8" | "bigint" | "bigserial" => "bigint".to_string(),
        "int2" | "smallint" => "smallint".to_string(),
        "bool" | "boolean" => "boolean".to_string(),
        "float4" | "real" => "real".to_string(),
        "float8" | "double precision" => "double precision".to_string(),
        _ => low,
    }
}

fn is_safe_widening(from: &str, to: &str) -> bool {
    let f = normalize_type(from);
    let t = normalize_type(to);
    matches!(
        (f.as_str(), t.as_str()),
        ("smallint", "integer")
            | ("smallint", "bigint")
            | ("integer", "bigint")
            | ("real", "double precision")
    ) || ((f.starts_with("character varying") || f.starts_with("varchar")) && t == "text")
}
