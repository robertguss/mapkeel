use crate::error::Result;
use crate::introspect::DbConn;
use crate::model::{ColumnInfo, ForeignKeyEdge, InferredEdge, TableInfo};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct DiscoverOptions {
    pub min_coverage: f64,
    pub sample_limit: usize,
    pub cross_schema_only: bool,
}

impl Default for DiscoverOptions {
    fn default() -> Self {
        Self {
            min_coverage: 60.0,
            sample_limit: 5000,
            cross_schema_only: false,
        }
    }
}

#[derive(Debug, Clone)]
struct KeySample {
    distinct_values: HashSet<String>,
    total_non_null: usize,
    max_multiplicity: usize,
}

impl KeySample {
    fn is_unique(&self) -> bool {
        self.max_multiplicity <= 1 && self.total_non_null > 0
    }

    fn uniqueness_ratio(&self) -> f64 {
        if self.total_non_null == 0 {
            0.0
        } else {
            self.distinct_values.len() as f64 / self.total_non_null as f64
        }
    }
}

pub fn discover_implicit_edges(
    db: &mut DbConn,
    tables: &[TableInfo],
    declared_fks: &[ForeignKeyEdge],
    opts: &DiscoverOptions,
) -> Result<Vec<InferredEdge>> {
    // Track declared pairs so we never duplicate an explicit SQL FK.
    let declared_pairs: HashSet<(String, String, String, String)> = declared_fks
        .iter()
        .map(|fk| {
            (
                fk.source_qualified(),
                fk.from_column.to_ascii_lowercase(),
                fk.target_qualified(),
                fk.to_column.to_ascii_lowercase(),
            )
        })
        .collect();

    // 1. Identify candidate identifier-like columns across populated base tables.
    let mut target_candidates: Vec<(usize, usize)> = Vec::new(); // (table_idx, col_idx)
    let mut source_candidates: Vec<(usize, usize)> = Vec::new();

    for (ti, tbl) in tables.iter().enumerate() {
        if tbl.kind != "table" || tbl.row_count == 0 {
            continue;
        }
        for (ci, col) in tbl.columns.iter().enumerate() {
            if !is_joinable_type(&col.data_type) {
                continue;
            }
            if is_key_like_column(col) {
                source_candidates.push((ti, ci));
                if col.is_primary_key || col.is_unique || is_entity_key_name(&col.name) {
                    target_candidates.push((ti, ci));
                }
            }
        }
    }

    // 2. Sample each candidate column at most ONCE (O(cols) fast read-only queries, never O(N^2)!).
    let mut cache: HashMap<(usize, usize), KeySample> = HashMap::new();
    let mut unique_cols: HashSet<(usize, usize)> = HashSet::new();
    unique_cols.extend(source_candidates.iter().copied());
    unique_cols.extend(target_candidates.iter().copied());

    for (ti, ci) in unique_cols {
        let tbl = &tables[ti];
        let col = &tbl.columns[ci];
        if let Some(sample) = sample_column_values(db, tbl, col, opts.sample_limit)
            && !sample.distinct_values.is_empty()
        {
            cache.insert((ti, ci), sample);
        }
    }

    // 3. Evaluate candidate pairs in memory (microseconds in Rust!).
    let mut edges = Vec::new();
    let mut seen_pair: HashSet<(String, String, String, String)> = HashSet::new();

    for &(sti, sci) in &source_candidates {
        let Some(src_sample) = cache.get(&(sti, sci)) else {
            continue;
        };
        let src_tbl = &tables[sti];
        let src_col = &src_tbl.columns[sci];

        // Skip generic 1-value constants unless table literally has 1 row.
        if src_sample.distinct_values.len() < 2 && src_tbl.row_count > 1 {
            continue;
        }

        for &(tti, tci) in &target_candidates {
            if sti == tti {
                continue;
            }
            let tgt_tbl = &tables[tti];
            let tgt_col = &tgt_tbl.columns[tci];
            if opts.cross_schema_only && src_tbl.schema == tgt_tbl.schema {
                continue;
            }
            let Some(tgt_sample) = cache.get(&(tti, tci)) else {
                continue;
            };

            // Target should be mostly unique (>= 85%) or a declared PK/unique key so arrows point toward entities.
            if !tgt_col.is_primary_key && !tgt_col.is_unique && tgt_sample.uniqueness_ratio() < 0.85
            {
                continue;
            }

            let pair_key = (
                src_tbl.qualified_name.clone(),
                src_col.name.to_ascii_lowercase(),
                tgt_tbl.qualified_name.clone(),
                tgt_col.name.to_ascii_lowercase(),
            );
            let rev_key = (
                tgt_tbl.qualified_name.clone(),
                tgt_col.name.to_ascii_lowercase(),
                src_tbl.qualified_name.clone(),
                src_col.name.to_ascii_lowercase(),
            );
            if declared_pairs.contains(&pair_key) || declared_pairs.contains(&rev_key) {
                continue;
            }

            let affinity = name_affinity(src_tbl, src_col, tgt_tbl, tgt_col);
            // Avoid spurious coincidental small-int overlap (e.g. courses.id=1..5 matching users.id=1..5):
            // Require meaningful name affinity when BOTH columns are bare `id` PKs!
            if src_col.name.eq_ignore_ascii_case("id") && tgt_col.name.eq_ignore_ascii_case("id") {
                continue;
            }
            if affinity == 0 {
                continue;
            }

            // Prefer orienting edges from referencing/non-PK column -> target PK column.
            if src_col.is_primary_key && !tgt_col.is_primary_key {
                continue;
            }
            // Deduplicate symmetric pairs regardless of direction.
            if seen_pair.contains(&pair_key) || seen_pair.contains(&rev_key) {
                continue;
            }

            // Compute direct overlap + normalized overlap (leading-zero / trim / lowercase).
            let direct_overlap = src_sample
                .distinct_values
                .iter()
                .filter(|v| tgt_sample.distinct_values.contains(*v))
                .count();
            let direct_pct = pct(direct_overlap, src_sample.distinct_values.len());

            let (best_overlap, best_pct, norm_kind) = if direct_pct >= opts.min_coverage {
                (direct_overlap, direct_pct, None)
            } else {
                // Probe leading-zero stripping + trim/lowercase normalization!
                let (lz_ov, lz_pct) = normalized_overlap(
                    &src_sample.distinct_values,
                    &tgt_sample.distinct_values,
                    strip_leading_zeros,
                );
                let (lc_ov, lc_pct) = normalized_overlap(
                    &src_sample.distinct_values,
                    &tgt_sample.distinct_values,
                    trim_lower,
                );
                if lz_pct >= opts.min_coverage && lz_pct >= lc_pct && lz_pct > direct_pct + 5.0 {
                    (lz_ov, lz_pct, Some("strip_leading_zeros".to_string()))
                } else if lc_pct >= opts.min_coverage && lc_pct > direct_pct + 5.0 {
                    (lc_ov, lc_pct, Some("lowercase_trim".to_string()))
                } else {
                    (direct_overlap, direct_pct, None)
                }
            };

            let min_ov = if src_sample.distinct_values.len() <= 2 {
                1
            } else {
                2
            };
            if best_overlap < min_ov || best_pct < opts.min_coverage {
                continue;
            }
            // Guard against coincidental low-cardinality lookup collisions on weak cross-schema
            // wildcard matches (e.g. a 6-row campus_id colliding with an unrelated sequential ID).
            if affinity == 1 && best_overlap < 10 {
                continue;
            }
            if affinity == 1
                && best_overlap < 25
                && is_small_int_domain(&src_sample.distinct_values)
            {
                continue;
            }

            seen_pair.insert(pair_key);

            let cardinality = match (src_sample.is_unique(), tgt_sample.is_unique()) {
                (true, true) => "1:1",
                (false, true) => "N:1",
                (true, false) => "1:N",
                (false, false) => "M:N",
            }
            .to_string();

            let confidence = if best_pct >= 85.0 && affinity >= 2 && norm_kind.is_none() {
                "high"
            } else {
                "medium"
            }
            .to_string();

            let sql_join_hint = match norm_kind.as_deref() {
                Some("strip_leading_zeros") => format!(
                    "LEFT JOIN {} t ON LTRIM(TRIM(s.{}::text), '0') = LTRIM(TRIM(t.{}::text), '0')",
                    tgt_tbl.qualified_name, src_col.name, tgt_col.name
                ),
                Some("lowercase_trim") => format!(
                    "LEFT JOIN {} t ON LOWER(TRIM(s.{}::text)) = LOWER(TRIM(t.{}::text))",
                    tgt_tbl.qualified_name, src_col.name, tgt_col.name
                ),
                _ => format!(
                    "LEFT JOIN {} t ON s.{} = t.{}",
                    tgt_tbl.qualified_name, src_col.name, tgt_col.name
                ),
            };

            edges.push(InferredEdge {
                from_schema: src_tbl.schema.clone(),
                from_table: src_tbl.name.clone(),
                from_column: src_col.name.clone(),
                to_schema: tgt_tbl.schema.clone(),
                to_table: tgt_tbl.name.clone(),
                to_column: tgt_col.name.clone(),
                match_pct: round2(best_pct),
                overlap_distinct: best_overlap,
                cardinality,
                confidence,
                needs_normalization: norm_kind,
                sql_join_hint,
            });
        }
    }

    // Sort highest match_pct + cross-schema first for crisp output.
    edges.sort_by(|a, b| {
        b.match_pct
            .partial_cmp(&a.match_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.source_qualified().cmp(&b.source_qualified()))
            .then_with(|| a.target_qualified().cmp(&b.target_qualified()))
    });

    Ok(edges)
}

fn is_joinable_type(dtype: &str) -> bool {
    let d = dtype.to_ascii_lowercase();
    !(d.contains("bool")
        || d.contains("float")
        || d.contains("double")
        || d.contains("real")
        || d.contains("numeric")
        || d.contains("decimal")
        || d.contains("date")
        || d.contains("time")
        || d.contains("json")
        || d.contains("bytea")
        || d.contains("blob")
        || d.contains("array")
        || d.ends_with("[]"))
}

fn is_key_like_column(col: &ColumnInfo) -> bool {
    if col.is_primary_key || col.is_unique {
        return true;
    }
    let n = col.name.to_ascii_lowercase();
    n == "id"
        || n.ends_with("_id")
        || n.ends_with("_key")
        || n.ends_with("_code")
        || n.ends_with("_uuid")
        || n.starts_with("sis_")
        || n == "email"
}

fn is_entity_key_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "id"
        || n.ends_with("_id")
        || n.ends_with("_key")
        || n.ends_with("_code")
        || n.starts_with("sis_")
        || n == "email"
}

/// Returns affinity score (0 = skip, 1 = compatible cross-system ID, 2 = strong naming match, 3 = exact/stem match).
fn name_affinity(
    src_tbl: &TableInfo,
    src_col: &ColumnInfo,
    tgt_tbl: &TableInfo,
    tgt_col: &ColumnInfo,
) -> u8 {
    let sc = src_col.name.to_ascii_lowercase();
    let tc = tgt_col.name.to_ascii_lowercase();
    let tgt_stem = singularize(&tgt_tbl.name.to_ascii_lowercase());
    let src_stem = singularize(&src_tbl.name.to_ascii_lowercase());

    // Exact column name match (e.g. user_id -> user_id, sis_user_id -> sis_user_id, course_id -> course_id)
    if sc == tc && sc != "id" {
        return 3;
    }
    // Classic FK pattern: enrollments.user_id -> users.id or submissions.course_id -> courses.id
    if tc == "id" && (sc == format!("{tgt_stem}_id") || sc.ends_with(&format!("_{tgt_stem}_id"))) {
        return 3;
    }
    // Reverse stem (1:1 extension table)
    if sc == "id" && (tc == format!("{src_stem}_id") || tc.ends_with(&format!("_{src_stem}_id"))) {
        return 2;
    }
    // Cross-system SIS/LMS semantic equivalents (Populi person_id/student_id <-> Canvas sis_user_id, course_code <-> sis_course_id, etc.)
    let person_family = [
        "person_id",
        "student_id",
        "student_person_id",
        "sis_user_id",
        "user_id",
        "external_id",
        "sis_id",
    ];
    if person_family.contains(&sc.as_str()) && person_family.contains(&tc.as_str()) {
        return 2;
    }
    let course_family = [
        "course_id",
        "sis_course_id",
        "course_code",
        "catalog_course_id",
        "section_id",
        "sis_section_id",
    ];
    if course_family.contains(&sc.as_str()) && course_family.contains(&tc.as_str()) {
        return 2;
    }
    let term_family = [
        "term_id",
        "academic_term_id",
        "enrollment_term_id",
        "sis_term_id",
        "term_code",
    ];
    if term_family.contains(&sc.as_str()) && term_family.contains(&tc.as_str()) {
        return 2;
    }
    // Cross-schema key match: if schemas differ and both are *_id / *_code / sis_* keys, allow data overlap to verify!
    if src_tbl.schema != tgt_tbl.schema && is_entity_key_name(&sc) && is_entity_key_name(&tc) {
        // Don't compare bare `id` with unrelated `*_id` unless stems match
        if sc != "id" && tc != "id" {
            return 1;
        }
    }
    0
}

fn singularize(s: &str) -> String {
    if let Some(base) = s.strip_suffix("ies")
        && base.len() >= 2
    {
        return format!("{base}y");
    }
    if let Some(base) = s.strip_suffix('s')
        && base.len() >= 2
        && !s.ends_with("ss")
    {
        return base.to_string();
    }
    s.to_string()
}

fn sample_column_values(
    db: &mut DbConn,
    tbl: &TableInfo,
    col: &ColumnInfo,
    limit: usize,
) -> Option<KeySample> {
    let q_col = col.name.replace('"', "\"\"");
    let q_tbl = tbl.name.replace('"', "\"\"");
    let q_sch = tbl.schema.replace('"', "\"\"");

    match db {
        DbConn::Postgres {
            client,
            timeout_secs,
            ..
        } => {
            let mut tx = client.build_transaction().read_only(true).start().ok()?;
            let _ = tx.batch_execute(&format!("SET LOCAL statement_timeout = '{timeout_secs}s';"));
            let sql = format!(
                "SELECT CAST(\"{q_col}\" AS TEXT) AS v, COUNT(*) AS cnt
                 FROM \"{q_sch}\".\"{q_tbl}\"
                 WHERE \"{q_col}\" IS NOT NULL AND CAST(\"{q_col}\" AS TEXT) <> ''
                 GROUP BY 1
                 LIMIT {limit}"
            );
            let rows = tx.query(&sql, &[]).ok()?;
            let mut distinct_values = HashSet::with_capacity(rows.len());
            let mut total_non_null = 0usize;
            let mut max_mult = 0usize;
            for r in rows {
                let v: String = r.get(0);
                let c: i64 = r.get(1);
                let cu = c.max(0) as usize;
                total_non_null += cu;
                if cu > max_mult {
                    max_mult = cu;
                }
                distinct_values.insert(v);
            }
            let _ = tx.rollback();
            Some(KeySample {
                distinct_values,
                total_non_null,
                max_multiplicity: max_mult,
            })
        }
        DbConn::Sqlite { conn, .. } => {
            let sql = format!(
                "SELECT CAST(\"{q_col}\" AS TEXT) AS v, COUNT(*) AS cnt
                 FROM \"{q_tbl}\"
                 WHERE \"{q_col}\" IS NOT NULL AND CAST(\"{q_col}\" AS TEXT) <> ''
                 GROUP BY 1
                 LIMIT {limit}"
            );
            let mut stmt = conn.prepare(&sql).ok()?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .ok()?;
            let mut distinct_values = HashSet::new();
            let mut total_non_null = 0usize;
            let mut max_mult = 0usize;
            for r in rows.flatten() {
                let (v, c) = r;
                let cu = c.max(0) as usize;
                total_non_null += cu;
                if cu > max_mult {
                    max_mult = cu;
                }
                distinct_values.insert(v);
            }
            Some(KeySample {
                distinct_values,
                total_non_null,
                max_multiplicity: max_mult,
            })
        }
    }
}

fn normalized_overlap(
    src: &HashSet<String>,
    tgt: &HashSet<String>,
    norm: fn(&str) -> String,
) -> (usize, f64) {
    let tgt_norm: HashSet<String> = tgt.iter().map(|v| norm(v)).collect();
    let matched = src.iter().filter(|v| tgt_norm.contains(&norm(v))).count();
    (matched, pct(matched, src.len()))
}

fn strip_leading_zeros(s: &str) -> String {
    let t = s.trim().trim_start_matches('0');
    if t.is_empty() {
        "0".to_string()
    } else {
        t.to_string()
    }
}

fn trim_lower(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

fn pct(part: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        (part as f64 / total as f64) * 100.0
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn is_small_int_domain(values: &HashSet<String>) -> bool {
    !values.is_empty()
        && values.iter().all(|v| {
            v.trim()
                .parse::<i64>()
                .map(|n| (0..=1000).contains(&n))
                .unwrap_or(false)
        })
}
