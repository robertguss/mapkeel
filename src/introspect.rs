use crate::error::{MapkeelError, Result};
use crate::model::{ColumnInfo, ForeignKeyEdge, IndexInfo, TableInfo};
use native_tls::TlsConnector;
use postgres::{Client as PgClient, NoTls};
use postgres_native_tls::MakeTlsConnector;
use rusqlite::{Connection as SqliteConn, OpenFlags};
use std::collections::{BTreeMap, HashMap, HashSet};
use url::Url;

pub enum DbConn {
    Postgres {
        client: PgClient,
        db_name: String,
        timeout_secs: u64,
    },
    Sqlite {
        conn: SqliteConn,
        db_name: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct IntrospectOptions {
    pub include_schemas: Vec<String>,
    pub exclude_schemas: Vec<String>,
    pub include_views: bool,
    pub exact_counts: bool,
}

impl DbConn {
    pub fn open(spec: &str, timeout_secs: u64) -> Result<Self> {
        let secs = if timeout_secs == 0 { 30 } else { timeout_secs };
        if spec.starts_with("postgres://") || spec.starts_with("postgresql://") {
            let (client, db_name) = connect_postgres(spec)?;
            Ok(Self::Postgres {
                client,
                db_name,
                timeout_secs: secs,
            })
        } else {
            let path = spec.strip_prefix("sqlite://").unwrap_or(spec);
            let conn = SqliteConn::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|e| {
                    MapkeelError::db(
                        format!("Failed opening SQLite database `{path}`: {e}"),
                        "Verify the SQLite file exists and is readable.",
                        false,
                    )
                })?;
            let db_name = std::path::Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(path)
                .to_string();
            Ok(Self::Sqlite { conn, db_name })
        }
    }

    pub fn engine(&self) -> &'static str {
        match self {
            Self::Postgres { .. } => "postgres",
            Self::Sqlite { .. } => "sqlite",
        }
    }

    pub fn db_name(&self) -> &str {
        match self {
            Self::Postgres { db_name, .. } | Self::Sqlite { db_name, .. } => db_name,
        }
    }

    pub fn introspect(
        &mut self,
        opts: &IntrospectOptions,
    ) -> Result<(Vec<TableInfo>, Vec<ForeignKeyEdge>)> {
        match self {
            Self::Postgres {
                client,
                timeout_secs,
                ..
            } => introspect_postgres(client, *timeout_secs, opts),
            Self::Sqlite { conn, .. } => introspect_sqlite(conn, opts),
        }
    }
}

fn connect_postgres(db_url: &str) -> Result<(PgClient, String)> {
    let parsed = Url::parse(db_url).map_err(|e| {
        MapkeelError::config(
            format!("Invalid PostgreSQL URL: {e}"),
            "Pass a valid URL like `postgres://user:pass@host:5432/dbname`.",
        )
    })?;
    let db_name = parsed.path().trim_start_matches('/').to_string();
    let db_name = if db_name.is_empty() {
        "postgres".to_string()
    } else {
        db_name
    };

    let sslmode = parsed
        .query_pairs()
        .find(|(k, _)| k.eq_ignore_ascii_case("sslmode"))
        .map(|(_, v)| v.to_string())
        .unwrap_or_default();
    let host = parsed.host_str().unwrap_or("localhost");
    let is_local = host == "localhost" || host == "127.0.0.1" || host == "::1";

    let use_tls = match sslmode.as_str() {
        "disable" => false,
        "require" | "verify-ca" | "verify-full" => true,
        _ => !is_local,
    };

    if use_tls {
        let mut builder = TlsConnector::builder();
        if sslmode == "require" || sslmode.is_empty() {
            builder.danger_accept_invalid_certs(true);
        }
        let connector = builder.build().map_err(|e| {
            MapkeelError::db(
                format!("Failed initializing TLS connector: {e}"),
                "Check TLS certificates or pass `?sslmode=disable` for local Postgres.",
                false,
            )
        })?;
        let tls = MakeTlsConnector::new(connector);
        let client = PgClient::connect(db_url, tls).map_err(|e| {
            MapkeelError::db(
                format!("PostgreSQL TLS connection failed: {e}"),
                "Verify host, port, credentials, and sslmode.",
                true,
            )
        })?;
        Ok((client, db_name))
    } else {
        let client = PgClient::connect(db_url, NoTls).map_err(|e| {
            MapkeelError::db(
                format!("PostgreSQL connection failed: {e}"),
                "Verify PostgreSQL is running and credentials/port are correct.",
                true,
            )
        })?;
        Ok((client, db_name))
    }
}

fn schema_allowed(schema: &str, opts: &IntrospectOptions) -> bool {
    let default_excluded = ["pg_catalog", "information_schema", "pg_toast"];
    if default_excluded.contains(&schema) || schema.starts_with("pg_temp_") {
        return false;
    }
    if opts
        .exclude_schemas
        .iter()
        .any(|s| s.eq_ignore_ascii_case(schema))
    {
        return false;
    }
    if opts.include_schemas.is_empty() {
        true
    } else {
        opts.include_schemas
            .iter()
            .any(|s| s.eq_ignore_ascii_case(schema))
    }
}

fn introspect_postgres(
    client: &mut PgClient,
    timeout_secs: u64,
    opts: &IntrospectOptions,
) -> Result<(Vec<TableInfo>, Vec<ForeignKeyEdge>)> {
    let mut tx = client
        .build_transaction()
        .read_only(true)
        .start()
        .map_err(|e| {
            MapkeelError::db(
                format!("Failed starting READ ONLY transaction: {e}"),
                "Ensure DB user has SELECT privileges.",
                true,
            )
        })?;

    tx.batch_execute(&format!("SET LOCAL statement_timeout = '{timeout_secs}s';"))
        .map_err(|e| {
            MapkeelError::db(format!("Failed setting statement_timeout: {e}"), "", false)
        })?;

    // 1. Tables & Views via pg_class + pg_namespace + pg_description
    let relkinds = if opts.include_views {
        "('r', 'p', 'v', 'm')"
    } else {
        "('r', 'p')"
    };
    let tbl_sql = format!(
        "SELECT n.nspname AS schema_name,
                c.relname AS table_name,
                c.relkind::text AS relkind,
                GREATEST(c.reltuples::bigint, 0) AS est_rows,
                obj_description(c.oid, 'pg_class') AS comment
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN {relkinds}
           AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
           AND n.nspname NOT LIKE 'pg_temp_%'
         ORDER BY n.nspname, c.relname"
    );

    let tbl_rows = tx.query(&tbl_sql, &[]).map_err(|e| {
        MapkeelError::db(
            format!("Failed querying pg_class: {e}"),
            "Check catalog permissions.",
            false,
        )
    })?;

    let mut tables_map: BTreeMap<(String, String), TableInfo> = BTreeMap::new();
    for r in tbl_rows {
        let schema: String = r.get(0);
        if !schema_allowed(&schema, opts) {
            continue;
        }
        let name: String = r.get(1);
        let relkind: String = r.get(2);
        let est_rows: i64 = r.get(3);
        let comment: Option<String> = r.get(4);
        let kind = match relkind.as_str() {
            "v" => "view",
            "m" => "materialized_view",
            _ => "table",
        }
        .to_string();

        // If reltuples is 0 (brand-new un-ANALYZEd table) or exact_counts is set, run quick exact COUNT(*) for base tables.
        let mut row_count = est_rows;
        if kind == "table" && (opts.exact_counts || est_rows == 0) {
            let q = format!(
                "SELECT COUNT(*) FROM \"{}\".\"{}\"",
                schema.replace('"', "\"\""),
                name.replace('"', "\"\"")
            );
            let _ = tx.batch_execute("SAVEPOINT _mk_cnt;");
            if let Ok(cr) = tx.query_one(&q, &[]) {
                row_count = cr.get::<_, i64>(0);
                let _ = tx.batch_execute("RELEASE SAVEPOINT _mk_cnt;");
            } else {
                let _ = tx.batch_execute("ROLLBACK TO SAVEPOINT _mk_cnt;");
            }
        }

        let qualified_name = format!("{schema}.{name}");
        tables_map.insert(
            (schema.clone(), name.clone()),
            TableInfo {
                schema,
                name,
                qualified_name,
                kind,
                row_count,
                comment,
                primary_key: Vec::new(),
                columns: Vec::new(),
                indexes: Vec::new(),
            },
        );
    }

    // 2. Columns via pg_attribute + format_type + col_description
    let col_sql = "
        SELECT n.nspname,
               c.relname,
               a.attname,
               pg_catalog.format_type(a.atttypid, a.atttypmod) AS data_type,
               NOT a.attnotnull AS is_nullable,
               pg_catalog.pg_get_expr(ad.adbin, ad.adrelid) AS default_expr,
               col_description(c.oid, a.attnum) AS comment
        FROM pg_catalog.pg_attribute a
        JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        LEFT JOIN pg_catalog.pg_attrdef ad ON ad.adrelid = c.oid AND ad.adnum = a.attnum
        WHERE a.attnum > 0
          AND NOT a.attisdropped
          AND n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
        ORDER BY n.nspname, c.relname, a.attnum";

    for r in tx
        .query(col_sql, &[])
        .map_err(|e| MapkeelError::db(format!("Failed querying pg_attribute: {e}"), "", false))?
    {
        let schema: String = r.get(0);
        let tname: String = r.get(1);
        if let Some(tbl) = tables_map.get_mut(&(schema, tname)) {
            tbl.columns.push(ColumnInfo {
                name: r.get(2),
                data_type: r.get(3),
                nullable: r.get(4),
                default_expr: r.get(5),
                is_primary_key: false,
                is_unique: false,
                is_foreign_key: false,
                comment: r.get(6),
            });
        }
    }

    // 3. Indexes & Primary Keys via pg_index
    let idx_sql = "
        SELECT n.nspname,
               t.relname AS table_name,
               i.relname AS index_name,
               ix.indisunique,
               ix.indisprimary,
               ARRAY(
                 SELECT a.attname
                 FROM unnest(ix.indkey) WITH ORDINALITY AS k(attnum, ord)
                 JOIN pg_catalog.pg_attribute a
                   ON a.attrelid = t.oid AND a.attnum = k.attnum
                 ORDER BY k.ord
               ) AS cols
        FROM pg_catalog.pg_index ix
        JOIN pg_catalog.pg_class t ON t.oid = ix.indrelid
        JOIN pg_catalog.pg_class i ON i.oid = ix.indexrelid
        JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
        WHERE n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
        ORDER BY n.nspname, t.relname, i.relname";

    for r in tx
        .query(idx_sql, &[])
        .map_err(|e| MapkeelError::db(format!("Failed querying pg_index: {e}"), "", false))?
    {
        let schema: String = r.get(0);
        let tname: String = r.get(1);
        let idx_name: String = r.get(2);
        let is_unique: bool = r.get(3);
        let is_primary: bool = r.get(4);
        let cols: Vec<String> = r.get(5);
        if let Some(tbl) = tables_map.get_mut(&(schema, tname)) {
            if is_primary {
                tbl.primary_key = cols.clone();
                for c in &mut tbl.columns {
                    if cols.contains(&c.name) {
                        c.is_primary_key = true;
                        if cols.len() == 1 {
                            c.is_unique = true;
                        }
                    }
                }
            } else if is_unique && cols.len() == 1 {
                for c in &mut tbl.columns {
                    if c.name == cols[0] {
                        c.is_unique = true;
                    }
                }
            }
            tbl.indexes.push(IndexInfo {
                name: idx_name,
                columns: cols,
                unique: is_unique,
                primary: is_primary,
            });
        }
    }

    // 4. Declared Foreign Keys via pg_constraint
    let fk_sql = "
        SELECT con.conname,
               ns_from.nspname AS from_schema,
               cl_from.relname AS from_table,
               att_from.attname AS from_col,
               ns_to.nspname AS to_schema,
               cl_to.relname AS to_table,
               att_to.attname AS to_col,
               CASE con.confdeltype
                 WHEN 'a' THEN 'NO ACTION'
                 WHEN 'r' THEN 'RESTRICT'
                 WHEN 'c' THEN 'CASCADE'
                 WHEN 'n' THEN 'SET NULL'
                 WHEN 'd' THEN 'SET DEFAULT'
                 ELSE NULL
               END AS on_delete
        FROM pg_catalog.pg_constraint con
        JOIN pg_catalog.pg_class cl_from ON cl_from.oid = con.conrelid
        JOIN pg_catalog.pg_namespace ns_from ON ns_from.oid = cl_from.relnamespace
        JOIN pg_catalog.pg_class cl_to ON cl_to.oid = con.confrelid
        JOIN pg_catalog.pg_namespace ns_to ON ns_to.oid = cl_to.relnamespace
        JOIN LATERAL unnest(con.conkey, con.confkey) WITH ORDINALITY AS cols(from_attnum, to_attnum, ord) ON true
        JOIN pg_catalog.pg_attribute att_from ON att_from.attrelid = cl_from.oid AND att_from.attnum = cols.from_attnum
        JOIN pg_catalog.pg_attribute att_to ON att_to.attrelid = cl_to.oid AND att_to.attnum = cols.to_attnum
        WHERE con.contype = 'f'
        ORDER BY ns_from.nspname, cl_from.relname, con.conname, cols.ord";

    let mut fks = Vec::new();
    for r in tx
        .query(fk_sql, &[])
        .map_err(|e| MapkeelError::db(format!("Failed querying pg_constraint: {e}"), "", false))?
    {
        let from_schema: String = r.get(1);
        let from_table: String = r.get(2);
        let from_col: String = r.get(3);
        let to_schema: String = r.get(4);
        let to_table: String = r.get(5);
        if !tables_map.contains_key(&(from_schema.clone(), from_table.clone())) {
            continue;
        }
        if let Some(tbl) = tables_map.get_mut(&(from_schema.clone(), from_table.clone())) {
            for c in &mut tbl.columns {
                if c.name == from_col {
                    c.is_foreign_key = true;
                }
            }
        }
        fks.push(ForeignKeyEdge {
            constraint_name: r.get(0),
            from_schema,
            from_table,
            from_column: from_col,
            to_schema,
            to_table,
            to_column: r.get(6),
            on_delete: r.get(7),
        });
    }

    let _ = tx.rollback();
    Ok((tables_map.into_values().collect(), fks))
}

fn introspect_sqlite(
    conn: &SqliteConn,
    opts: &IntrospectOptions,
) -> Result<(Vec<TableInfo>, Vec<ForeignKeyEdge>)> {
    if !opts.include_schemas.is_empty()
        && !opts
            .include_schemas
            .iter()
            .any(|s| s.eq_ignore_ascii_case("main"))
    {
        return Ok((Vec::new(), Vec::new()));
    }

    let type_filter = if opts.include_views {
        "type IN ('table', 'view')"
    } else {
        "type = 'table'"
    };
    let sql = format!(
        "SELECT name, type FROM sqlite_master WHERE {type_filter} AND name NOT LIKE 'sqlite_%' ORDER BY name"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| MapkeelError::db(format!("SQLite catalog query failed: {e}"), "", false))?;
    let raw_tables: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| MapkeelError::db(format!("SQLite catalog scan failed: {e}"), "", false))?
        .filter_map(|r| r.ok())
        .collect();

    let mut tables = Vec::new();
    let mut fks = Vec::new();

    for (tname, kind) in raw_tables {
        let qname = tname.replace('"', "\"\"");
        let row_count: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM \"{qname}\""), [], |r| {
                r.get(0)
            })
            .unwrap_or(0);

        // Columns via PRAGMA table_info
        let mut columns = Vec::new();
        let mut pk_cols: Vec<(i64, String)> = Vec::new();
        let mut col_stmt = conn
            .prepare(&format!("PRAGMA table_info(\"{qname}\")"))
            .map_err(|e| MapkeelError::db(format!("PRAGMA table_info failed: {e}"), "", false))?;
        let col_rows = col_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })
            .map_err(|e| {
                MapkeelError::db(format!("PRAGMA table_info read failed: {e}"), "", false)
            })?;

        for cr in col_rows.flatten() {
            let (cname, dtype, notnull, dflt, pk_ord) = cr;
            if pk_ord > 0 {
                pk_cols.push((pk_ord, cname.clone()));
            }
            columns.push(ColumnInfo {
                name: cname,
                data_type: if dtype.is_empty() {
                    "TEXT".to_string()
                } else {
                    dtype
                },
                nullable: notnull == 0 && pk_ord == 0,
                default_expr: dflt,
                is_primary_key: pk_ord > 0,
                is_unique: false,
                is_foreign_key: false,
                comment: None,
            });
        }
        pk_cols.sort_by_key(|(ord, _)| *ord);
        let primary_key: Vec<String> = pk_cols.into_iter().map(|(_, n)| n).collect();
        if primary_key.len() == 1 {
            for c in &mut columns {
                if c.name == primary_key[0] {
                    c.is_unique = true;
                }
            }
        }

        // Indexes via PRAGMA index_list + index_info
        let mut indexes = Vec::new();
        let mut unique_single_cols = HashSet::new();
        if let Ok(mut idx_stmt) = conn.prepare(&format!("PRAGMA index_list(\"{qname}\")"))
            && let Ok(idx_rows) = idx_stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
        {
            for ir in idx_rows.flatten() {
                let (iname, uniq, origin) = ir;
                let iq = iname.replace('"', "\"\"");
                let mut icols = Vec::new();
                if let Ok(mut ii_stmt) = conn.prepare(&format!("PRAGMA index_info(\"{iq}\")"))
                    && let Ok(ii_rows) = ii_stmt.query_map([], |r| r.get::<_, Option<String>>(2))
                {
                    for col_opt in ii_rows.flatten().flatten() {
                        icols.push(col_opt);
                    }
                }
                if uniq != 0 && icols.len() == 1 {
                    unique_single_cols.insert(icols[0].clone());
                }
                indexes.push(IndexInfo {
                    name: iname,
                    columns: icols,
                    unique: uniq != 0,
                    primary: origin == "pk",
                });
            }
        }
        if !primary_key.is_empty() && !indexes.iter().any(|i| i.primary) {
            indexes.push(IndexInfo {
                name: format!("{tname}_pkey"),
                columns: primary_key.clone(),
                unique: true,
                primary: true,
            });
        }
        for c in &mut columns {
            if unique_single_cols.contains(&c.name) {
                c.is_unique = true;
            }
        }

        // Foreign keys via PRAGMA foreign_key_list
        let mut fk_cols = HashSet::new();
        if let Ok(mut fk_stmt) = conn.prepare(&format!("PRAGMA foreign_key_list(\"{qname}\")"))
            && let Ok(fk_rows) = fk_stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })
        {
            let mut to_pk_fallback: HashMap<String, String> = HashMap::new();
            for fr in fk_rows.flatten() {
                let (id, to_table, from_col, to_col_opt, on_del) = fr;
                fk_cols.insert(from_col.clone());
                let to_col = to_col_opt.unwrap_or_else(|| {
                    to_pk_fallback
                        .entry(to_table.clone())
                        .or_insert_with(|| "id".to_string())
                        .clone()
                });
                fks.push(ForeignKeyEdge {
                    constraint_name: format!("fk_{tname}_{id}"),
                    from_schema: "main".to_string(),
                    from_table: tname.clone(),
                    from_column: from_col,
                    to_schema: "main".to_string(),
                    to_table,
                    to_column: to_col,
                    on_delete: on_del,
                });
            }
        }
        for c in &mut columns {
            if fk_cols.contains(&c.name) {
                c.is_foreign_key = true;
            }
        }

        tables.push(TableInfo {
            schema: "main".to_string(),
            qualified_name: format!("main.{tname}"),
            name: tname,
            kind,
            row_count,
            comment: None,
            primary_key,
            columns,
            indexes,
        });
    }

    Ok((tables, fks))
}
