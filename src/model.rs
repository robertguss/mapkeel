use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnomalySeverity {
    High,
    Medium,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default_expr: Option<String>,
    pub is_primary_key: bool,
    pub is_unique: bool,
    pub is_foreign_key: bool,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableInfo {
    pub schema: String,
    pub name: String,
    pub qualified_name: String,
    pub kind: String, // "table" | "view" | "materialized_view"
    pub row_count: i64,
    pub comment: Option<String>,
    pub primary_key: Vec<String>,
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForeignKeyEdge {
    pub constraint_name: String,
    pub from_schema: String,
    pub from_table: String,
    pub from_column: String,
    pub to_schema: String,
    pub to_table: String,
    pub to_column: String,
    pub on_delete: Option<String>,
}

impl ForeignKeyEdge {
    pub fn source_qualified(&self) -> String {
        format!("{}.{}", self.from_schema, self.from_table)
    }

    pub fn target_qualified(&self) -> String {
        format!("{}.{}", self.to_schema, self.to_table)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferredEdge {
    pub from_schema: String,
    pub from_table: String,
    pub from_column: String,
    pub to_schema: String,
    pub to_table: String,
    pub to_column: String,
    pub match_pct: f64,
    pub overlap_distinct: usize,
    pub cardinality: String, // "1:1" | "N:1" | "1:N" | "M:N"
    pub confidence: String,  // "high" | "medium"
    pub needs_normalization: Option<String>,
    pub sql_join_hint: String,
}

impl InferredEdge {
    pub fn source_qualified(&self) -> String {
        format!("{}.{}", self.from_schema, self.from_table)
    }

    pub fn target_qualified(&self) -> String {
        format!("{}.{}", self.to_schema, self.to_table)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaAnomaly {
    pub code: String,
    pub severity: AnomalySeverity,
    pub table: String,
    pub column: Option<String>,
    pub message: String,
    pub fix_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaSummary {
    pub name: String,
    pub table_count: usize,
    pub view_count: usize,
    pub total_rows: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseMap {
    pub database: String,
    pub engine: String, // "postgres" | "sqlite"
    pub schema_count: usize,
    pub table_count: usize,
    pub view_count: usize,
    pub total_columns: usize,
    pub total_rows: i64,
    pub declared_fk_count: usize,
    pub inferred_edge_count: usize,
    pub high_anomaly_count: usize,
    pub schemas: Vec<SchemaSummary>,
    pub tables: Vec<TableInfo>,
    pub foreign_keys: Vec<ForeignKeyEdge>,
    pub inferred_edges: Vec<InferredEdge>,
    pub anomalies: Vec<SchemaAnomaly>,
}
