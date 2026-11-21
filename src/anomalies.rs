use crate::model::{AnomalySeverity, ForeignKeyEdge, InferredEdge, SchemaAnomaly, TableInfo};
use std::collections::{HashMap, HashSet};

pub fn detect_anomalies(
    tables: &[TableInfo],
    fks: &[ForeignKeyEdge],
    inferred: &[InferredEdge],
) -> Vec<SchemaAnomaly> {
    let mut anomalies = Vec::new();

    // Quick lookup of table -> column -> canonical type
    let mut col_types: HashMap<(String, String), String> = HashMap::new();
    for t in tables {
        for c in &t.columns {
            col_types.insert(
                (t.qualified_name.clone(), c.name.to_ascii_lowercase()),
                canonical_type(&c.data_type),
            );
        }
    }

    // Track connected tables (declared OR inferred)
    let mut connected: HashSet<String> = HashSet::new();
    for fk in fks {
        connected.insert(fk.source_qualified());
        connected.insert(fk.target_qualified());
    }
    for e in inferred {
        connected.insert(e.source_qualified());
        connected.insert(e.target_qualified());
    }

    for tbl in tables {
        if tbl.kind != "table" {
            continue;
        }

        // A001: Missing Primary Key
        if tbl.primary_key.is_empty() {
            anomalies.push(SchemaAnomaly {
                code: "A001_MISSING_PRIMARY_KEY".to_string(),
                severity: AnomalySeverity::High,
                table: tbl.qualified_name.clone(),
                column: None,
                message: format!(
                    "Table `{}` has no declared PRIMARY KEY ({} rows).",
                    tbl.qualified_name, tbl.row_count
                ),
                fix_hint: format!(
                    "Add a PRIMARY KEY constraint on `{}` to guarantee uniqueness and safe upserts.",
                    tbl.qualified_name
                ),
            });
        }

        // A003: Empty Table
        if tbl.row_count == 0 {
            anomalies.push(SchemaAnomaly {
                code: "A003_EMPTY_TABLE".to_string(),
                severity: AnomalySeverity::Info,
                table: tbl.qualified_name.clone(),
                column: None,
                message: format!("Table `{}` currently has 0 rows.", tbl.qualified_name),
                fix_hint: "Verify whether ingestion has run or if this table is deprecated."
                    .to_string(),
            });
        }

        // A004: Wide Table (>50 columns)
        if tbl.columns.len() > 50 {
            anomalies.push(SchemaAnomaly {
                code: "A004_WIDE_TABLE".to_string(),
                severity: AnomalySeverity::Medium,
                table: tbl.qualified_name.clone(),
                column: None,
                message: format!(
                    "Table `{}` has {} columns (>50 wide-table threshold).",
                    tbl.qualified_name,
                    tbl.columns.len()
                ),
                fix_hint: "Consider projecting only needed columns in staging views to avoid SELECT * bloat.".to_string(),
            });
        }

        // A005: Single-Column Table
        if tbl.columns.len() == 1 {
            anomalies.push(SchemaAnomaly {
                code: "A005_SINGLE_COLUMN_TABLE".to_string(),
                severity: AnomalySeverity::Info,
                table: tbl.qualified_name.clone(),
                column: Some(tbl.columns[0].name.clone()),
                message: format!(
                    "Table `{}` has only 1 column (`{}`).",
                    tbl.qualified_name, tbl.columns[0].name
                ),
                fix_hint: "Confirm whether this is a lookup/allowlist table or incomplete schema."
                    .to_string(),
            });
        }

        // A007: Isolated Table (zero declared or inferred edges, only meaningful when >=2 tables exist)
        if tables.len() >= 2 && !connected.contains(&tbl.qualified_name) {
            anomalies.push(SchemaAnomaly {
                code: "A007_ISOLATED_TABLE".to_string(),
                severity: AnomalySeverity::Info,
                table: tbl.qualified_name.clone(),
                column: None,
                message: format!(
                    "Table `{}` has no declared foreign keys and no discovered join edges.",
                    tbl.qualified_name
                ),
                fix_hint: "Verify if this is an intentional standalone seed/audit table or needs an explicit join key.".to_string(),
            });
        }

        // A008: Duplicate Indexes covering identical column sequences
        let mut seen_idx: HashMap<Vec<String>, String> = HashMap::new();
        for idx in &tbl.indexes {
            if idx.columns.is_empty() {
                continue;
            }
            if let Some(prev) = seen_idx.get(&idx.columns) {
                anomalies.push(SchemaAnomaly {
                    code: "A008_DUPLICATE_INDEX".to_string(),
                    severity: AnomalySeverity::Medium,
                    table: tbl.qualified_name.clone(),
                    column: Some(idx.columns.join(",")),
                    message: format!(
                        "Indexes `{prev}` and `{}` on `{}` index the exact same column(s) ({}).",
                        idx.name,
                        tbl.qualified_name,
                        idx.columns.join(", ")
                    ),
                    fix_hint: format!(
                        "Drop the redundant index `{}` to save write overhead.",
                        idx.name
                    ),
                });
            } else {
                seen_idx.insert(idx.columns.clone(), idx.name.clone());
            }
        }
    }

    // FK-level anomalies: A002 (unindexed FK) and A006 (FK type mismatch)
    let tbl_by_qname: HashMap<&str, &TableInfo> = tables
        .iter()
        .map(|t| (t.qualified_name.as_str(), t))
        .collect();

    for fk in fks {
        let from_q = fk.source_qualified();
        let to_q = fk.target_qualified();

        // A002: Unindexed FK column
        if let Some(tbl) = tbl_by_qname.get(from_q.as_str()) {
            let has_leading_idx = tbl.indexes.iter().any(|idx| {
                idx.columns
                    .first()
                    .map(|c| c.eq_ignore_ascii_case(&fk.from_column))
                    .unwrap_or(false)
            });
            if !has_leading_idx {
                anomalies.push(SchemaAnomaly {
                    code: "A002_UNINDEXED_FOREIGN_KEY".to_string(),
                    severity: AnomalySeverity::Medium,
                    table: from_q.clone(),
                    column: Some(fk.from_column.clone()),
                    message: format!(
                        "Foreign key `{}.{}` -> `{}.{}` has no supporting index on `{}`.",
                        from_q, fk.from_column, to_q, fk.to_column, fk.from_column
                    ),
                    fix_hint: format!(
                        "CREATE INDEX idx_{}_{} ON {} ({});",
                        fk.from_table, fk.from_column, from_q, fk.from_column
                    ),
                });
            }
        }

        // A006: FK Type Mismatch
        if let (Some(ft), Some(tt)) = (
            col_types.get(&(from_q.clone(), fk.from_column.to_ascii_lowercase())),
            col_types.get(&(to_q.clone(), fk.to_column.to_ascii_lowercase())),
        ) && ft != tt
        {
            anomalies.push(SchemaAnomaly {
                code: "A006_FK_TYPE_MISMATCH".to_string(),
                severity: AnomalySeverity::High,
                table: from_q.clone(),
                column: Some(fk.from_column.clone()),
                message: format!(
                    "FK type mismatch: `{}.{}` ({ft}) references `{}.{}` ({tt}).",
                    from_q, fk.from_column, to_q, fk.to_column
                ),
                fix_hint:
                    "Align column data types so Postgres can use indexes without implicit casts."
                        .to_string(),
            });
        }
    }

    // Sort High -> Medium -> Info, then table name
    anomalies.sort_by(|a, b| {
        let sa = match a.severity {
            AnomalySeverity::High => 0,
            AnomalySeverity::Medium => 1,
            AnomalySeverity::Info => 2,
        };
        let sb = match b.severity {
            AnomalySeverity::High => 0,
            AnomalySeverity::Medium => 1,
            AnomalySeverity::Info => 2,
        };
        sa.cmp(&sb).then_with(|| a.table.cmp(&b.table))
    });

    anomalies
}

fn canonical_type(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if s == "int4" || s == "integer" || s == "int" || s == "serial" {
        "int4".to_string()
    } else if s == "int8" || s == "bigint" || s == "bigserial" {
        "int8".to_string()
    } else if s == "int2" || s == "smallint" {
        "int2".to_string()
    } else if s == "text" || s.starts_with("character varying") || s.starts_with("varchar") {
        "text".to_string()
    } else {
        s
    }
}
