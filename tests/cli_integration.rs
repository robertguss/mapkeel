use assert_cmd::Command;
use predicates::prelude::*;
use rusqlite::Connection;
use tempfile::TempDir;

fn mapkeel() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mapkeel"))
}

#[test]
fn map_sqlite_discovers_implicit_fks_anomalies_and_renders_html_mermaid_md() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("lake.db");
    let html_path = dir.path().join("catalog.html");
    let mmd_path = dir.path().join("er.mmd");
    let md_path = dir.path().join("schema.md");

    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "
        PRAGMA foreign_keys = ON;
        CREATE TABLE populi_students (
            person_id TEXT PRIMARY KEY,
            full_name TEXT NOT NULL,
            email TEXT NOT NULL
        );
        INSERT INTO populi_students VALUES
          ('1001', 'Alice', 'alice@wts.edu'),
          ('1002', 'Bob', 'bob@wts.edu'),
          ('1003', 'Carol', 'carol@wts.edu'),
          ('1004', 'Dave', 'dave@wts.edu');

        -- No declared FK to populi_students, and zero-padded sis_user_id!
        -- Also intentionally missing a PRIMARY KEY to test A001_MISSING_PRIMARY_KEY!
        CREATE TABLE canvas_pseudonyms (
            user_id INT NOT NULL,
            sis_user_id TEXT NOT NULL,
            workflow_state TEXT NOT NULL
        );
        INSERT INTO canvas_pseudonyms VALUES
          (501, '001001', 'active'),
          (502, '001002', 'active'),
          (503, '001003', 'active'),
          (504, '001004', 'active');

        -- Has a declared FK to populi_students WITHOUT an index on student_id -> A002_UNINDEXED_FOREIGN_KEY
        CREATE TABLE advising_notes (
            id INT PRIMARY KEY,
            student_id TEXT NOT NULL REFERENCES populi_students(person_id),
            note TEXT
        );
        INSERT INTO advising_notes VALUES
          (1, '1001', 'On track'),
          (2, '1002', 'Check in');
        ",
    )
    .unwrap();
    drop(conn);

    let out = mapkeel()
        .args([
            "map",
            &format!("sqlite://{}", db_path.display()),
            "--format",
            "json",
            "--html",
            html_path.to_str().unwrap(),
            "--mermaid",
            mmd_path.to_str().unwrap(),
            "--md",
            md_path.to_str().unwrap(),
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["table_count"], 3);
    assert_eq!(v["declared_fk_count"], 1);

    // Must discover canvas_pseudonyms.sis_user_id -> populi_students.person_id WITH strip_leading_zeros!
    let inferred = v["inferred_edges"].as_array().unwrap();
    assert!(
        inferred.iter().any(|e| {
            e["from_table"] == "canvas_pseudonyms"
                && e["from_column"] == "sis_user_id"
                && e["to_table"] == "populi_students"
                && e["to_column"] == "person_id"
                && e["needs_normalization"] == "strip_leading_zeros"
        }),
        "expected discovered sis_user_id -> person_id edge with normalization in {inferred:?}"
    );

    // Must detect missing PK and unindexed FK anomalies!
    let anomaly_codes: Vec<&str> = v["anomalies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["code"].as_str().unwrap())
        .collect();
    assert!(
        anomaly_codes.contains(&"A001_MISSING_PRIMARY_KEY"),
        "expected A001 in {anomaly_codes:?}"
    );
    assert!(
        anomaly_codes.contains(&"A002_UNINDEXED_FOREIGN_KEY"),
        "expected A002 in {anomaly_codes:?}"
    );

    // Verify rendered artifacts exist and contain SVG/Mermaid/Markdown essentials
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("<svg"));
    assert!(html.contains("mapkeel Catalog"));
    assert!(html.contains("strip_leading_zeros"));

    let mmd = std::fs::read_to_string(&mmd_path).unwrap();
    assert!(mmd.contains("erDiagram"));
    assert!(mmd.contains("inferred sis_user_id -> person_id"));

    let md = std::fs::read_to_string(&md_path).unwrap();
    assert!(md.contains("```mermaid"));
    assert!(md.contains("A001_MISSING_PRIMARY_KEY"));

    // --fail-on-high should exit 1 because of A001_MISSING_PRIMARY_KEY
    mapkeel()
        .args([
            "map",
            &format!("sqlite://{}", db_path.display()),
            "--fail-on-high",
            "--format",
            "agent",
        ])
        .assert()
        .code(1);
}

#[test]
fn init_contracts_bootstraps_odcs_and_toml() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("app.db");
    let odcs_dir = dir.path().join("contracts-odcs");
    let toml_dir = dir.path().join("contracts-toml");

    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE, score REAL);",
    )
    .unwrap();
    drop(conn);

    mapkeel()
        .args([
            "init-contracts",
            &format!("sqlite://{}", db_path.display()),
            "--out",
            odcs_dir.to_str().unwrap(),
            "--contract-format",
            "odcs",
            "--format",
            "json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"count\": 1"));

    let odcs = std::fs::read_to_string(odcs_dir.join("main/users.datacontract.yaml")).unwrap();
    assert!(odcs.contains("apiVersion: v3.2.0"));
    assert!(odcs.contains("primaryKey: true"));

    mapkeel()
        .args([
            "init-contracts",
            &format!("sqlite://{}", db_path.display()),
            "--out",
            toml_dir.to_str().unwrap(),
            "--contract-format",
            "toml",
        ])
        .assert()
        .success();

    let dk_toml = std::fs::read_to_string(toml_dir.join("main/users.toml")).unwrap();
    assert!(dk_toml.contains("[columns.\"id\"]"));
    assert!(dk_toml.contains("unique = true"));
}

#[test]
fn diff_detects_breaking_schema_drift_from_snapshot_vs_live_sqlite() {
    let dir = TempDir::new().unwrap();
    let db_v1 = dir.path().join("v1.db");
    let db_v2 = dir.path().join("v2.db");
    let snap = dir.path().join("v1.snapshot.json");
    let html_diff = dir.path().join("diff.html");
    let md_diff = dir.path().join("diff.md");

    let c1 = Connection::open(&db_v1).unwrap();
    c1.execute_batch(
        "
        CREATE TABLE students (id INTEGER PRIMARY KEY, email TEXT, legacy_col TEXT);
        CREATE TABLE legacy_audit (id INTEGER PRIMARY KEY);
        ",
    )
    .unwrap();
    drop(c1);

    // Save v1 JSON snapshot
    mapkeel()
        .args([
            "map",
            &format!("sqlite://{}", db_v1.display()),
            "--no-discover-fks",
            "--snapshot",
            snap.to_str().unwrap(),
            "--format",
            "agent",
        ])
        .assert()
        .success();

    // v2 drops legacy_audit (breaking!), drops legacy_col (breaking!), tightens email to NOT NULL (breaking!),
    // adds a new table missing a PK (new anomaly!), and adds a nullable bio column (compatible).
    let c2 = Connection::open(&db_v2).unwrap();
    c2.execute_batch(
        "
        CREATE TABLE students (id INTEGER PRIMARY KEY, email TEXT NOT NULL, bio TEXT);
        CREATE TABLE raw_events (payload TEXT);
        ",
    )
    .unwrap();
    drop(c2);

    // Diff v1 snapshot vs live v2 DB with --fail-on-breaking -> exit 1!
    let out = mapkeel()
        .args([
            "diff",
            snap.to_str().unwrap(),
            &format!("sqlite://{}", db_v2.display()),
            "--fail-on-breaking",
            "--fail-on-new-anomalies",
            "--html",
            html_diff.to_str().unwrap(),
            "--md",
            md_diff.to_str().unwrap(),
            "--format",
            "json",
        ])
        .assert()
        .code(1)
        .get_output()
        .stdout
        .clone();

    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["verdict"], "FAIL");
    assert_eq!(v["removed_tables"][0], "main.legacy_audit");
    assert_eq!(v["added_tables"][0], "main.raw_events");
    assert_eq!(v["removed_columns"][0], "main.students.legacy_col");
    assert!(v["breaking_count"].as_u64().unwrap() >= 3);
    assert!(
        v["new_anomalies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["code"] == "A001_MISSING_PRIMARY_KEY")
    );
    assert!(
        std::fs::read_to_string(&html_diff)
            .unwrap()
            .contains("mapkeel Diff")
    );
    assert!(
        std::fs::read_to_string(&md_diff)
            .unwrap()
            .contains("D002_TABLE_REMOVED")
    );

    // Diff v1 snapshot vs v1 DB -> IDENTICAL (exit 0!)
    mapkeel()
        .args([
            "diff",
            snap.to_str().unwrap(),
            &format!("sqlite://{}", db_v1.display()),
            "--fail-on-any",
            "--format",
            "agent",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("verdict: IDENTICAL"));
}

#[test]
fn skill_prints_and_installs() {
    let dir = TempDir::new().unwrap();
    mapkeel()
        .args(["skill"])
        .assert()
        .success()
        .stdout(predicate::str::contains("name: mapkeel"));

    mapkeel()
        .args(["skill", "--install", dir.path().to_str().unwrap()])
        .assert()
        .success();
    assert!(dir.path().join("mapkeel/SKILL.md").exists());
}
