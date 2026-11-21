use crate::diff::SchemaDiffReport;
use crate::error::{MapkeelError, Result};
use crate::model::{AnomalySeverity, DatabaseMap, TableInfo};
use indexmap::IndexMap;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Render a clean Mermaid `erDiagram` with declared FKs (solid) and inferred edges (dashed).
pub fn render_mermaid(map: &DatabaseMap) -> String {
    let mut out = String::from("erDiagram\n");
    for tbl in &map.tables {
        let id = mermaid_id(&tbl.qualified_name);
        out.push_str(&format!("    {id} {{\n"));
        for col in tbl.columns.iter().take(20) {
            let dtype = sanitize_mermaid_type(&col.data_type);
            let cname = sanitize_mermaid_ident(&col.name);
            let mut keys = Vec::new();
            if col.is_primary_key {
                keys.push("PK");
            }
            if col.is_foreign_key {
                keys.push("FK");
            }
            let key_suffix = if keys.is_empty() {
                String::new()
            } else {
                format!(" {}", keys.join(","))
            };
            out.push_str(&format!("        {dtype} {cname}{key_suffix}\n"));
        }
        if tbl.columns.len() > 20 {
            out.push_str(&format!(
                "        string _more_{}_cols\n",
                tbl.columns.len() - 20
            ));
        }
        out.push_str("    }\n");
    }

    for fk in &map.foreign_keys {
        let from = mermaid_id(&fk.source_qualified());
        let to = mermaid_id(&fk.target_qualified());
        out.push_str(&format!(
            "    {to} ||--o{{ {from} : \"{} -> {}\"\n",
            fk.from_column, fk.to_column
        ));
    }

    for e in &map.inferred_edges {
        let from = mermaid_id(&e.source_qualified());
        let to = mermaid_id(&e.target_qualified());
        let rel = match e.cardinality.as_str() {
            "1:1" => "||..||",
            "1:N" => "}o..||",
            "M:N" => "}o..o{",
            _ => "||..o{",
        };
        let norm = e
            .needs_normalization
            .as_deref()
            .map(|n| format!(" [{n}]"))
            .unwrap_or_default();
        out.push_str(&format!(
            "    {to} {rel} {from} : \"inferred {} -> {} ({:.0}% {}{norm})\"\n",
            e.from_column, e.to_column, e.match_pct, e.cardinality
        ));
    }

    out
}

/// Render a complete GitHub-flavored Markdown data dictionary with embedded Mermaid ER diagram.
pub fn render_markdown(map: &DatabaseMap) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# Database Schema Map: `{}` ({})\n\n",
        map.database, map.engine
    ));
    out.push_str(&format!(
        "- **Schemas:** {} | **Tables:** {} | **Views:** {} | **Total Rows:** {}\n",
        map.schema_count, map.table_count, map.view_count, map.total_rows
    ));
    out.push_str(&format!(
        "- **Declared FKs:** {} | **Discovered Implicit Edges:** {} | **Anomalies:** {} ({} high)\n\n",
        map.declared_fk_count,
        map.inferred_edge_count,
        map.anomalies.len(),
        map.high_anomaly_count
    ));

    out.push_str("## Entity-Relationship Diagram\n\n```mermaid\n");
    out.push_str(&render_mermaid(map));
    out.push_str("```\n\n");

    if !map.inferred_edges.is_empty() {
        out.push_str("## Discovered Implicit Relationships\n\n");
        out.push_str("| From | To | Match % | Cardinality | Normalization | SQL Join Hint |\n");
        out.push_str("|---|---|---:|---|---|---|\n");
        for e in &map.inferred_edges {
            out.push_str(&format!(
                "| `{}.{}` | `{}.{}` | {:.1}% | `{}` | {} | `{}` |\n",
                e.source_qualified(),
                e.from_column,
                e.target_qualified(),
                e.to_column,
                e.match_pct,
                e.cardinality,
                e.needs_normalization.as_deref().unwrap_or("none"),
                e.sql_join_hint.replace('|', "\\|")
            ));
        }
        out.push('\n');
    }

    if !map.anomalies.is_empty() {
        out.push_str("## Schema Anomalies\n\n");
        out.push_str("| Severity | Code | Table | Details | Fix Hint |\n");
        out.push_str("|---|---|---|---|---|\n");
        for a in &map.anomalies {
            out.push_str(&format!(
                "| `{:?}` | `{}` | `{}` | {} | {} |\n",
                a.severity,
                a.code,
                a.table,
                a.message.replace('|', "\\|"),
                a.fix_hint.replace('|', "\\|")
            ));
        }
        out.push('\n');
    }

    out.push_str("## Tables & Views\n\n");
    for tbl in &map.tables {
        out.push_str(&format!(
            "### `{}` ({}, {} rows)\n\n",
            tbl.qualified_name, tbl.kind, tbl.row_count
        ));
        if let Some(c) = &tbl.comment {
            out.push_str(&format!("> {c}\n\n"));
        }
        out.push_str("| Column | Type | Nullable | Keys | Default | Comment |\n");
        out.push_str("|---|---|---|---|---|---|\n");
        for col in &tbl.columns {
            let mut k = Vec::new();
            if col.is_primary_key {
                k.push("PK");
            }
            if col.is_foreign_key {
                k.push("FK");
            }
            if col.is_unique && !col.is_primary_key {
                k.push("UQ");
            }
            out.push_str(&format!(
                "| `{}` | `{}` | {} | {} | {} | {} |\n",
                col.name,
                col.data_type,
                if col.nullable { "YES" } else { "NO" },
                if k.is_empty() {
                    "—".to_string()
                } else {
                    k.join(", ")
                },
                col.default_expr
                    .as_deref()
                    .map(|d| format!("`{d}`"))
                    .unwrap_or_else(|| "—".to_string()),
                col.comment.as_deref().unwrap_or("")
            ));
        }
        out.push('\n');
    }

    out
}

/// Render a zero-Graphviz, zero-dependency, self-contained interactive HTML Data Catalog + Inline SVG ER Diagram!
pub fn render_html(map: &DatabaseMap) -> String {
    let svg_er = render_svg_er_diagram(map);
    let mut body = String::new();

    body.push_str(&format!(
        "<header><div><h1>⚓ mapkeel Catalog — {}</h1><div class=\"meta\">Engine: {} · {} schema(s) · Zero-Graphviz Inline SVG ER Diagram</div></div><button class=\"btn\" onclick=\"toggleTheme()\">Toggle Light/Dark</button></header>",
        esc(&map.database),
        esc(&map.engine),
        map.schema_count
    ));

    body.push_str("<div class=\"kpis\">");
    body.push_str(&kpi("Schemas", &map.schema_count.to_string()));
    body.push_str(&kpi("Tables", &map.table_count.to_string()));
    body.push_str(&kpi("Views", &map.view_count.to_string()));
    body.push_str(&kpi("Total Rows", &fmt_i64(map.total_rows)));
    body.push_str(&kpi("Declared FKs", &map.declared_fk_count.to_string()));
    body.push_str(&kpi("Inferred Edges", &map.inferred_edge_count.to_string()));
    body.push_str(&kpi("Anomalies", &map.anomalies.len().to_string()));
    body.push_str("</div>");

    // Interactive SVG ER Diagram panel
    body.push_str("<h2>Interactive ER Diagram <span class=\"meta\" style=\"font-weight:400\">(solid = declared FK · dashed = discovered implicit join · click any table box to jump)</span></h2>");
    body.push_str("<div class=\"card\"><div class=\"er-toolbar\"><button class=\"btn\" onclick=\"zoomEr(1.15)\">Zoom +</button><button class=\"btn\" onclick=\"zoomEr(0.87)\">Zoom −</button><button class=\"btn\" onclick=\"resetEr()\">Reset</button></div><div class=\"er-wrap\"><div id=\"er-stage\">");
    body.push_str(&svg_er);
    body.push_str("</div></div></div>");

    // Discovered Implicit Join Edges
    if !map.inferred_edges.is_empty() {
        body.push_str("<h2>Discovered Implicit &amp; Cross-Schema Relationships</h2><div class=\"card\" style=\"overflow-x:auto\"><table><thead><tr><th>From</th><th>To</th><th class=\"num\">Match %</th><th>Cardinality</th><th>Confidence</th><th>SQL Join Hint</th></tr></thead><tbody>");
        for e in &map.inferred_edges {
            let conf_cls = if e.confidence == "high" {
                "b-pass"
            } else {
                "b-med"
            };
            let norm_badge = e
                .needs_normalization
                .as_deref()
                .map(|n| format!(" <span class=\"badge b-high\">NORM:{}</span>", esc(n)))
                .unwrap_or_default();
            body.push_str(&format!(
                "<tr><td><code>{}.{}</code></td><td><code>{}.{}</code></td><td class=\"num\">{:.1}%</td><td><span class=\"badge b-type\">{}</span></td><td><span class=\"badge {conf_cls}\">{}</span>{norm_badge}</td><td><code>{}</code></td></tr>",
                esc(&e.source_qualified()),
                esc(&e.from_column),
                esc(&e.target_qualified()),
                esc(&e.to_column),
                e.match_pct,
                esc(&e.cardinality),
                esc(&e.confidence.to_uppercase()),
                esc(&e.sql_join_hint)
            ));
        }
        body.push_str("</tbody></table></div>");
    }

    // Schema Anomalies
    body.push_str("<h2>Schema Anomalies</h2><div class=\"card\">");
    if map.anomalies.is_empty() {
        body.push_str("<span class=\"badge b-pass\">CLEAN</span> No schema anomalies detected.");
    } else {
        for a in &map.anomalies {
            let cls = match a.severity {
                AnomalySeverity::High => "b-high",
                AnomalySeverity::Medium => "b-med",
                AnomalySeverity::Info => "b-info",
            };
            body.push_str(&format!(
                "<div class=\"alert-row\"><span class=\"badge {cls}\">{}</span><div><strong>{}</strong><div class=\"hint\">Fix: {}</div></div></div>",
                esc(&a.code),
                esc(&a.message),
                esc(&a.fix_hint)
            ));
        }
    }
    body.push_str("</div>");

    // Searchable Table Dictionary
    body.push_str("<h2>Data Dictionary</h2>");
    body.push_str("<input class=\"search\" type=\"search\" placeholder=\"Search tables, schemas, or column names...\" oninput=\"filterTables(this.value)\" />");

    for tbl in &map.tables {
        let search_blob = format!(
            "{} {} {}",
            tbl.qualified_name.to_ascii_lowercase(),
            tbl.kind,
            tbl.columns
                .iter()
                .map(|c| c.name.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(" ")
        );
        let anchor = html_anchor(&tbl.qualified_name);
        body.push_str(&format!(
            "<div id=\"{anchor}\" class=\"card tbl-card\" data-search=\"{}\">",
            esc(&search_blob)
        ));
        body.push_str(&format!(
            "<div class=\"col-head\"><div><span class=\"col-name\">{}</span> <span class=\"badge b-type\">{}</span></div><div class=\"meta\">{} rows · {} columns · {} index(es)</div></div>",
            esc(&tbl.qualified_name),
            esc(&tbl.kind),
            fmt_i64(tbl.row_count),
            tbl.columns.len(),
            tbl.indexes.len()
        ));
        if let Some(c) = &tbl.comment {
            body.push_str(&format!(
                "<div class=\"hint\" style=\"margin-bottom:8px\">{}</div>",
                esc(c)
            ));
        }
        body.push_str("<table><thead><tr><th>Column</th><th>Type</th><th>Null</th><th>Keys</th><th>Default</th></tr></thead><tbody>");
        for col in &tbl.columns {
            let mut badges = String::new();
            if col.is_primary_key {
                badges.push_str("<span class=\"badge b-pass\">PK</span> ");
            }
            if col.is_foreign_key {
                badges.push_str("<span class=\"badge b-type\">FK</span> ");
            }
            if col.is_unique && !col.is_primary_key {
                badges.push_str("<span class=\"badge b-med\">UQ</span> ");
            }
            body.push_str(&format!(
                "<tr><td><code>{}</code></td><td><code>{}</code></td><td>{}</td><td>{badges}</td><td><code>{}</code></td></tr>",
                esc(&col.name),
                esc(&col.data_type),
                if col.nullable { "YES" } else { "NO" },
                esc(col.default_expr.as_deref().unwrap_or("—"))
            ));
        }
        body.push_str("</tbody></table></div>");
    }

    format!(
        "<!DOCTYPE html><html lang=\"en\" data-theme=\"dark\"><head><meta charset=\"utf-8\"/><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"/><title>mapkeel — {}</title><style>{CATALOG_CSS}</style></head><body><div class=\"wrap\">{body}<div class=\"footer\">Generated offline by <strong>mapkeel</strong> · Keel Data Stack (Zero-Java · Zero-Graphviz)</div></div>{CATALOG_JS}</body></html>",
        esc(&map.database)
    )
}

/// Render a PR-ready Markdown summary of a schema diff.
pub fn render_diff_markdown(r: &SchemaDiffReport) -> String {
    let mut out = format!(
        "# Schema Diff: `{}` → `{}` (`{}`)\n\n",
        r.baseline_db, r.candidate_db, r.verdict
    );
    out.push_str(&format!(
        "- **Total Changes:** {} (**Breaking:** {})\n",
        r.total_changes, r.breaking_count
    ));
    out.push_str(&format!(
        "- **Tables:** +{} / -{} | **Columns:** +{} / -{} / ~{} | **Indexes:** +{} / -{} | **FKs:** +{} / -{}\n",
        r.added_tables.len(),
        r.removed_tables.len(),
        r.added_columns.len(),
        r.removed_columns.len(),
        r.modified_columns.len(),
        r.added_indexes.len(),
        r.removed_indexes.len(),
        r.added_fks.len(),
        r.removed_fks.len()
    ));
    out.push_str(&format!(
        "- **Anomalies:** +{} new / {} resolved\n\n",
        r.new_anomalies.len(),
        r.resolved_anomalies.len()
    ));

    if !r.changes.is_empty() {
        out.push_str("## Schema Changes\n\n");
        out.push_str("| Breaking | Code | Table | Details | Fix Hint |\n");
        out.push_str("|---|---|---|---|---|\n");
        for c in &r.changes {
            out.push_str(&format!(
                "| {} | `{}` | `{}` | {} | {} |\n",
                if c.breaking { "YES" } else { "no" },
                c.code,
                c.table,
                c.message.replace('|', "\\|"),
                c.fix_hint.replace('|', "\\|")
            ));
        }
        out.push('\n');
    }

    if !r.new_anomalies.is_empty() {
        out.push_str("## Newly Introduced Anomalies\n\n");
        for a in &r.new_anomalies {
            out.push_str(&format!(
                "- `[{:?}:{}]` {} — *Fix:* {}\n",
                a.severity, a.code, a.message, a.fix_hint
            ));
        }
        out.push('\n');
    }

    out
}

/// Render a self-contained offline HTML Schema Drift Dashboard.
pub fn render_diff_html(r: &SchemaDiffReport) -> String {
    let v_cls = match r.verdict.as_str() {
        "FAIL" | "BREAKING" => "b-high",
        "COMPATIBLE" => "b-med",
        _ => "b-pass",
    };
    let mut body = format!(
        "<header><div><h1>⚓ mapkeel Diff — {} → {}</h1><div class=\"meta\">Verdict: <span class=\"badge {v_cls}\">{}</span> · {} total change(s), {} breaking</div></div><button class=\"btn\" onclick=\"toggleTheme()\">Toggle Light/Dark</button></header>",
        esc(&r.baseline_db),
        esc(&r.candidate_db),
        esc(&r.verdict),
        r.total_changes,
        r.breaking_count
    );

    body.push_str("<div class=\"kpis\">");
    body.push_str(&kpi("Verdict", &r.verdict));
    body.push_str(&kpi("Breaking Changes", &r.breaking_count.to_string()));
    body.push_str(&kpi(
        "Tables (+ / -)",
        &format!("+{} / -{}", r.added_tables.len(), r.removed_tables.len()),
    ));
    body.push_str(&kpi(
        "Columns (+ / - / ~)",
        &format!(
            "+{} / -{} / ~{}",
            r.added_columns.len(),
            r.removed_columns.len(),
            r.modified_columns.len()
        ),
    ));
    body.push_str(&kpi(
        "New Anomalies",
        &format!("+{}", r.new_anomalies.len()),
    ));
    body.push_str("</div>");

    if !r.failures.is_empty() {
        body.push_str("<h2>CI Gate Failures</h2><div class=\"card\">");
        for f in &r.failures {
            body.push_str(&format!(
                "<div class=\"alert-row\"><span class=\"badge b-high\">FAIL</span><div><strong>{}</strong></div></div>",
                esc(f)
            ));
        }
        body.push_str("</div>");
    }

    body.push_str("<h2>Schema Changes</h2><div class=\"card\">");
    if r.changes.is_empty() {
        body.push_str("<span class=\"badge b-pass\">IDENTICAL</span> Zero schema drift detected.");
    } else {
        for c in &r.changes {
            let cls = if c.breaking {
                "b-high"
            } else if c.severity == "medium" {
                "b-med"
            } else {
                "b-info"
            };
            let brk = if c.breaking {
                " <span class=\"badge b-high\">BREAKING</span>"
            } else {
                ""
            };
            body.push_str(&format!(
                "<div class=\"alert-row\"><span class=\"badge {cls}\">{}</span><div><strong>{}</strong>{brk}<div class=\"hint\">Fix: {}</div></div></div>",
                esc(&c.code),
                esc(&c.message),
                esc(&c.fix_hint)
            ));
        }
    }
    body.push_str("</div>");

    if !r.new_anomalies.is_empty() {
        body.push_str("<h2>Newly Introduced Anomalies</h2><div class=\"card\">");
        for a in &r.new_anomalies {
            let cls = match a.severity {
                AnomalySeverity::High => "b-high",
                AnomalySeverity::Medium => "b-med",
                AnomalySeverity::Info => "b-info",
            };
            body.push_str(&format!(
                "<div class=\"alert-row\"><span class=\"badge {cls}\">{}</span><div><strong>{}</strong><div class=\"hint\">Fix: {}</div></div></div>",
                esc(&a.code),
                esc(&a.message),
                esc(&a.fix_hint)
            ));
        }
        body.push_str("</div>");
    }

    format!(
        "<!DOCTYPE html><html lang=\"en\" data-theme=\"dark\"><head><meta charset=\"utf-8\"/><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"/><title>mapkeel Diff — {} → {}</title><style>{CATALOG_CSS}</style></head><body><div class=\"wrap\">{body}<div class=\"footer\">Generated offline by <strong>mapkeel</strong> · Keel Data Stack</div></div>{CATALOG_JS}</body></html>",
        esc(&r.baseline_db),
        esc(&r.candidate_db)
    )
}

/// Deterministic schema-grouped inline SVG ER diagram renderer (zero Graphviz!).
fn render_svg_er_diagram(map: &DatabaseMap) -> String {
    if map.tables.is_empty() {
        return "<div class=\"hint\">No tables to diagram.</div>".to_string();
    }

    // Group tables by schema (each schema gets its own vertical lane, making Populi <-> Canvas <-> Watermark crystal clear!).
    let mut by_schema: BTreeMap<&str, Vec<&TableInfo>> = BTreeMap::new();
    for t in &map.tables {
        by_schema.entry(t.schema.as_str()).or_default().push(t);
    }

    let box_w = 240.0_f64;
    let lane_gap = 96.0_f64;
    let row_h = 20.0_f64;
    let head_h = 34.0_f64;
    let pad_y = 24.0_f64;
    let max_cols_shown = 8usize;

    // If only 1 schema with >4 tables, split into 2-3 grid columns so it isn't super tall!
    let lanes: Vec<(String, Vec<&TableInfo>)> = if by_schema.len() == 1 && map.tables.len() > 4 {
        let cols_count = if map.tables.len() > 9 { 3 } else { 2 };
        let mut grid: Vec<(String, Vec<&TableInfo>)> = (0..cols_count)
            .map(|i| (format!("{} ({})", map.tables[0].schema, i + 1), Vec::new()))
            .collect();
        for (idx, t) in map.tables.iter().enumerate() {
            grid[idx % cols_count].1.push(t);
        }
        grid
    } else {
        by_schema
            .into_iter()
            .map(|(s, v)| (s.to_string(), v))
            .collect()
    };

    struct NodeBox {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        col_y: HashMap<String, f64>,
    }

    let mut nodes: HashMap<String, NodeBox> = HashMap::new();
    let mut max_y = 220.0_f64;
    let total_w = (lanes.len() as f64) * (box_w + lane_gap) + 40.0;

    let mut boxes_svg = String::new();
    for (lane_idx, (lane_label, tbls)) in lanes.iter().enumerate() {
        let x = 24.0 + (lane_idx as f64) * (box_w + lane_gap);
        boxes_svg.push_str(&format!(
            "<text x=\"{x:.1}\" y=\"22\" fill=\"var(--muted)\" font-size=\"11\" font-weight=\"700\" font-family=\"monospace\" letter-spacing=\"0.06em\">SCHEMA: {}</text>",
            esc(&lane_label.to_ascii_uppercase())
        ));
        let mut y = 38.0;
        for tbl in tbls {
            let shown = tbl.columns.len().min(max_cols_shown);
            let extra_row = usize::from(tbl.columns.len() > max_cols_shown);
            let h = head_h + ((shown + extra_row) as f64) * row_h + 10.0;

            let mut col_y = HashMap::new();
            let anchor = html_anchor(&tbl.qualified_name);

            boxes_svg.push_str(&format!(
                "<g class=\"er-node\" onclick=\"jumpTable('{anchor}')\" style=\"cursor:pointer\">"
            ));
            boxes_svg.push_str(&format!(
                "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{box_w:.1}\" height=\"{h:.1}\" rx=\"8\" fill=\"var(--surface-2)\" stroke=\"var(--border)\" stroke-width=\"1.2\"/>"
            ));
            boxes_svg.push_str(&format!(
                "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{box_w:.1}\" height=\"{head_h:.1}\" rx=\"8\" fill=\"var(--surface)\" stroke=\"var(--border)\" stroke-width=\"1\"/>"
            ));
            boxes_svg.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" fill=\"var(--text)\" font-size=\"12\" font-weight=\"700\" font-family=\"monospace\">{}</text>",
                x + 10.0,
                y + 21.0,
                esc(&truncate_str(&tbl.name, 22))
            ));
            boxes_svg.push_str(&format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\" fill=\"var(--muted)\" font-size=\"10\" font-family=\"monospace\">{}r</text>",
                x + box_w - 10.0,
                y + 21.0,
                tbl.row_count
            ));

            for (ci, col) in tbl.columns.iter().take(max_cols_shown).enumerate() {
                let cy = y + head_h + 15.0 + (ci as f64) * row_h;
                col_y.insert(col.name.to_ascii_lowercase(), cy - 4.0);
                let marker = if col.is_primary_key {
                    "PK "
                } else if col.is_foreign_key {
                    "FK "
                } else {
                    "   "
                };
                let fill = if col.is_primary_key {
                    "var(--green)"
                } else if col.is_foreign_key {
                    "var(--accent)"
                } else {
                    "var(--text)"
                };
                boxes_svg.push_str(&format!(
                    "<text x=\"{:.1}\" y=\"{cy:.1}\" fill=\"{fill}\" font-size=\"11\" font-family=\"monospace\">{marker}{}</text>",
                    x + 10.0,
                    esc(&truncate_str(&col.name, 20))
                ));
                boxes_svg.push_str(&format!(
                    "<text x=\"{:.1}\" y=\"{cy:.1}\" text-anchor=\"end\" fill=\"var(--muted)\" font-size=\"9.5\" font-family=\"monospace\">{}</text>",
                    x + box_w - 10.0,
                    esc(&truncate_str(&col.data_type, 10))
                ));
            }
            if tbl.columns.len() > max_cols_shown {
                let cy = y + head_h + 15.0 + (max_cols_shown as f64) * row_h;
                boxes_svg.push_str(&format!(
                    "<text x=\"{:.1}\" y=\"{cy:.1}\" fill=\"var(--muted)\" font-size=\"10\" font-family=\"monospace\">+{} more columns…</text>",
                    x + 10.0,
                    tbl.columns.len() - max_cols_shown
                ));
            }
            boxes_svg.push_str("</g>");

            nodes.insert(
                tbl.qualified_name.clone(),
                NodeBox {
                    x,
                    y,
                    w: box_w,
                    h,
                    col_y,
                },
            );
            y += h + pad_y;
            if y > max_y {
                max_y = y;
            }
        }
    }

    // Draw edges behind/around nodes
    let mut edges_svg = String::new();
    let draw_curve = |a: &NodeBox,
                      a_col: &str,
                      b: &NodeBox,
                      b_col: &str,
                      color: &str,
                      dashed: bool,
                      label: &str|
     -> String {
        let ay = a
            .col_y
            .get(&a_col.to_ascii_lowercase())
            .copied()
            .unwrap_or(a.y + a.h / 2.0);
        let by = b
            .col_y
            .get(&b_col.to_ascii_lowercase())
            .copied()
            .unwrap_or(b.y + b.h / 2.0);

        let (x1, x2, c1x, c2x) = if (a.x - b.x).abs() < 1.0 {
            // Same lane: bow smoothly out to the right margin
            let rx = a.x + a.w;
            (rx, rx, rx + 54.0, rx + 54.0)
        } else if a.x < b.x {
            let x1 = a.x + a.w;
            let x2 = b.x;
            let dx = (x2 - x1) * 0.45;
            (x1, x2, x1 + dx, x2 - dx)
        } else {
            let x1 = a.x;
            let x2 = b.x + b.w;
            let dx = (x1 - x2) * 0.45;
            (x1, x2, x1 - dx, x2 + dx)
        };
        let dash_attr = if dashed {
            " stroke-dasharray=\"6,4\""
        } else {
            ""
        };
        let mid_x = (x1 + x2) / 2.0 + if (a.x - b.x).abs() < 1.0 { 42.0 } else { 0.0 };
        let mid_y = (ay + by) / 2.0 - 4.0;
        format!(
            "<path d=\"M {x1:.1} {ay:.1} C {c1x:.1} {ay:.1}, {c2x:.1} {by:.1}, {x2:.1} {by:.1}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"1.8\"{dash_attr} opacity=\"0.88\"><title>{}</title></path><circle cx=\"{x1:.1}\" cy=\"{ay:.1}\" r=\"3\" fill=\"{color}\"/><circle cx=\"{x2:.1}\" cy=\"{by:.1}\" r=\"3.5\" fill=\"{color}\"/><text x=\"{mid_x:.1}\" y=\"{mid_y:.1}\" text-anchor=\"middle\" fill=\"{color}\" font-size=\"9.5\" font-family=\"monospace\">{}</text>",
            esc(label),
            esc(label)
        )
    };

    for fk in &map.foreign_keys {
        if let (Some(a), Some(b)) = (
            nodes.get(&fk.source_qualified()),
            nodes.get(&fk.target_qualified()),
        ) {
            edges_svg.push_str(&draw_curve(
                a,
                &fk.from_column,
                b,
                &fk.to_column,
                "var(--accent)",
                false,
                &format!("FK {}", fk.from_column),
            ));
        }
    }

    for e in &map.inferred_edges {
        if let (Some(a), Some(b)) = (
            nodes.get(&e.source_qualified()),
            nodes.get(&e.target_qualified()),
        ) {
            edges_svg.push_str(&draw_curve(
                a,
                &e.from_column,
                b,
                &e.to_column,
                "var(--amber)",
                true,
                &format!("{:.0}% {}", e.match_pct, e.cardinality),
            ));
        }
    }

    let total_h = (max_y + 24.0).max(240.0);
    format!(
        "<svg viewBox=\"0 0 {total_w:.0} {total_h:.0}\" width=\"{total_w:.0}\" height=\"{total_h:.0}\" role=\"img\" aria-label=\"Entity-Relationship Diagram\">{edges_svg}{boxes_svg}</svg>"
    )
}

/// Bootstrap `datakeel.toml` or ODCS v3.2.0 YAML contracts for every table in the catalog.
pub fn write_contracts(map: &DatabaseMap, out_dir: &Path, fmt: &str) -> Result<Vec<String>> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| MapkeelError::io(e, &out_dir.display().to_string()))?;

    let mut written = Vec::new();
    for tbl in &map.tables {
        if tbl.kind != "table" {
            continue;
        }
        let schema_dir = out_dir.join(&tbl.schema);
        std::fs::create_dir_all(&schema_dir)
            .map_err(|e| MapkeelError::io(e, &schema_dir.display().to_string()))?;

        let (filename, content) =
            if fmt.eq_ignore_ascii_case("odcs") || fmt.eq_ignore_ascii_case("yaml") {
                (
                    format!("{}.datacontract.yaml", tbl.name),
                    table_to_odcs(tbl),
                )
            } else {
                (format!("{}.toml", tbl.name), table_to_datakeel_toml(tbl))
            };

        let path = schema_dir.join(filename);
        std::fs::write(&path, content)
            .map_err(|e| MapkeelError::io(e, &path.display().to_string()))?;
        written.push(path.display().to_string());
    }
    Ok(written)
}

fn map_logical_type(dtype: &str) -> &'static str {
    let d = dtype.to_ascii_lowercase();
    if d.contains("int") || d.contains("serial") {
        "integer"
    } else if d.contains("numeric")
        || d.contains("decimal")
        || d.contains("float")
        || d.contains("double")
        || d.contains("real")
    {
        "number"
    } else if d.contains("bool") {
        "boolean"
    } else if d == "date" {
        "date"
    } else if d.contains("timestamp") {
        "timestamp"
    } else if d.contains("json") {
        "object"
    } else {
        "string"
    }
}

fn table_to_datakeel_toml(tbl: &TableInfo) -> String {
    let mut out = format!("name = \"{}\"\nversion = \"1.0.0\"\n\n", tbl.qualified_name);
    for col in &tbl.columns {
        out.push_str(&format!("[columns.\"{}\"]\n", col.name));
        out.push_str(&format!(
            "type = \"{}\"\n",
            map_logical_type(&col.data_type)
        ));
        out.push_str(&format!("required = {}\n", !col.nullable));
        if col.is_unique {
            out.push_str("unique = true\n");
        }
        out.push('\n');
    }
    out
}

fn table_to_odcs(tbl: &TableInfo) -> String {
    let mut props = Vec::new();
    for col in &tbl.columns {
        let mut p = IndexMap::new();
        p.insert("name", serde_json::json!(col.name));
        p.insert(
            "logicalType",
            serde_json::json!(map_logical_type(&col.data_type)),
        );
        p.insert("physicalType", serde_json::json!(col.data_type));
        p.insert("required", serde_json::json!(!col.nullable));
        if col.is_primary_key {
            p.insert("primaryKey", serde_json::json!(true));
        }
        if col.is_unique {
            p.insert("unique", serde_json::json!(true));
        }
        props.push(p);
    }
    let doc = serde_json::json!({
        "apiVersion": "v3.2.0",
        "kind": "DataContract",
        "id": tbl.qualified_name,
        "name": tbl.qualified_name,
        "version": "1.0.0",
        "status": "draft",
        "schema": [
            {
                "name": tbl.name,
                "physicalName": tbl.qualified_name,
                "physicalType": "table",
                "properties": props
            }
        ]
    });
    serde_yaml_ng::to_string(&doc).unwrap_or_default()
}

fn mermaid_id(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn sanitize_mermaid_type(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if clean.is_empty() {
        "text".to_string()
    } else {
        clean
    }
}

fn sanitize_mermaid_ident(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn html_anchor(s: &str) -> String {
    format!("tbl-{}", mermaid_id(s))
}

fn truncate_str(s: &str, max: usize) -> String {
    let mut chars = s.chars();
    let pref: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{pref}…")
    } else {
        pref
    }
}

fn fmt_i64(n: i64) -> String {
    let neg = n < 0;
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let mut res: String = out.chars().rev().collect();
    if neg {
        res.insert(0, '-');
    }
    res
}

fn kpi(label: &str, val: &str) -> String {
    format!(
        "<div class=\"kpi\"><div class=\"label\">{}</div><div class=\"val\">{}</div></div>",
        esc(label),
        esc(val)
    )
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

const CATALOG_CSS: &str = r#"
:root {
  --bg: #0f1117; --surface: #171a23; --surface-2: #1f2430; --border: #2c3344;
  --text: #e8ecf5; --muted: #9aa4b8; --accent: #38bdf8; --green: #34d399;
  --amber: #fbbf24; --red: #f87171;
  --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  --sans: Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
}
[data-theme="light"] {
  --bg: #f6f8fb; --surface: #ffffff; --surface-2: #f1f5f9; --border: #dce3ee;
  --text: #0f172a; --muted: #475569; --accent: #0284c7; --green: #059669;
  --amber: #d97706; --red: #dc2626;
}
* { box-sizing: border-box; }
body { margin: 0; padding: 28px 20px 64px; font-family: var(--sans); background: var(--bg); color: var(--text); line-height: 1.5; }
.wrap { max-width: 1200px; margin: 0 auto; }
header { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; padding-bottom: 18px; border-bottom: 1px solid var(--border); margin-bottom: 22px; }
h1 { margin: 0; font-size: 1.5rem; letter-spacing: -0.02em; }
h2 { margin: 28px 0 12px; font-size: 1.1rem; }
.meta { color: var(--muted); font-size: 0.87rem; }
.btn { background: var(--surface-2); color: var(--text); border: 1px solid var(--border); border-radius: 8px; padding: 6px 12px; cursor: pointer; font-size: 0.82rem; }
.kpis { display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: 12px; margin-bottom: 22px; }
.kpi { background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px; }
.kpi .label { font-size: 0.75rem; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
.kpi .val { font-size: 1.4rem; font-weight: 700; margin-top: 4px; font-variant-numeric: tabular-nums; }
.card { background: var(--surface); border: 1px solid var(--border); border-radius: 12px; padding: 16px 18px; margin-bottom: 14px; }
.badge { display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 0.72rem; font-weight: 600; font-family: var(--mono); }
.b-high { background: rgba(248,113,113,0.16); color: var(--red); border: 1px solid rgba(248,113,113,0.35); }
.b-med { background: rgba(251,191,36,0.16); color: var(--amber); border: 1px solid rgba(251,191,36,0.35); }
.b-info, .b-pass { background: rgba(52,211,153,0.16); color: var(--green); border: 1px solid rgba(52,211,153,0.35); }
.b-type { background: rgba(56,189,248,0.14); color: var(--accent); border: 1px solid rgba(56,189,248,0.3); }
.alert-row { display: flex; gap: 10px; align-items: flex-start; padding: 9px 0; border-bottom: 1px solid var(--border); font-size: 0.9rem; }
.alert-row:last-child { border-bottom: none; }
.hint { color: var(--muted); font-size: 0.82rem; margin-top: 2px; }
.search { width: 100%; max-width: 420px; padding: 8px 12px; border-radius: 8px; border: 1px solid var(--border); background: var(--surface); color: var(--text); margin-bottom: 14px; font-size: 0.9rem; }
.col-head { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 8px; margin-bottom: 10px; }
.col-name { font-family: var(--mono); font-size: 1rem; font-weight: 700; }
.er-toolbar { display: flex; gap: 8px; margin-bottom: 10px; }
.er-wrap { overflow: auto; max-height: 620px; border: 1px solid var(--border); border-radius: 8px; background: var(--bg); padding: 12px; }
#er-stage { transform-origin: top left; transition: transform 0.12s ease; }
table { width: 100%; border-collapse: collapse; font-size: 0.85rem; }
th, td { text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--border); }
th { color: var(--muted); font-weight: 600; font-size: 0.78rem; text-transform: uppercase; }
td.num, th.num { text-align: right; font-variant-numeric: tabular-nums; font-family: var(--mono); }
code { font-family: var(--mono); font-size: 0.82rem; }
.footer { margin-top: 36px; text-align: center; color: var(--muted); font-size: 0.8rem; }
"#;

const CATALOG_JS: &str = r#"
<script>
let erScale = 1.0;
function toggleTheme() {
  const root = document.documentElement;
  root.dataset.theme = root.dataset.theme === 'light' ? 'dark' : 'light';
}
function zoomEr(factor) {
  erScale = Math.max(0.4, Math.min(2.4, erScale * factor));
  document.getElementById('er-stage').style.transform = `scale(${erScale})`;
}
function resetEr() {
  erScale = 1.0;
  document.getElementById('er-stage').style.transform = 'scale(1)';
}
function jumpTable(id) {
  const el = document.getElementById(id);
  if (el) el.scrollIntoView({ behavior: 'smooth', block: 'start' });
}
function filterTables(q) {
  const needle = q.toLowerCase();
  document.querySelectorAll('.tbl-card').forEach(el => {
    el.style.display = el.dataset.search.includes(needle) ? '' : 'none';
  });
}
</script>
"#;
