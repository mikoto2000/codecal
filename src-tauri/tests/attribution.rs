use codecal_lib::{attribution::WorkKey, store::Store};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;

const ISSUE: &str = "https://github.com/demo/alpha/issues/39";
const PR: &str = "https://github.com/demo/alpha/pull/39";
const OTHER: &str = "https://github.com/demo/beta/issues/39";

fn codex_event(kind: &str, payload: Value, minute: u8) -> String {
    json!({"timestamp":format!("2026-11-20T10:{minute:02}:00Z"),"type":kind,"payload":payload})
        .to_string()
        + "\n"
}

fn assign(store: &mut Store, scope: &str, keys: &[WorkKey], change: Value) -> Result<(), String> {
    store.edit_attribution(
        serde_json::from_value(json!({
            "type":"assign","scope":scope,"keys":keys,"change":change
        }))
        .unwrap(),
    )
}

fn link(url: &str, category: Option<&str>) -> Value {
    json!({"mode":"link","url":url,"category":category})
}

fn parent(store: &mut Store, pr_url: &str, issue_url: Option<&str>) -> Result<(), String> {
    store.edit_attribution(
        serde_json::from_value(json!({
            "type":"set_parent","pr_url":pr_url,"issue_url":issue_url
        }))
        .unwrap(),
    )
}

#[test]
fn rei_run_assignment_remains_editable_after_a_late_conversation_id() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("rei");
    let events = root.join("projects/example/events");
    fs::create_dir_all(&events).unwrap();
    let path = events.join("events.jsonl");
    fs::write(
        &path,
        format!(
            "{}\n",
            json!({
                "id":"start","projectId":"example","runId":"run","version":1,
                "type":"AGENT_RUN_STARTED","timestamp":"2026-11-20T10:00:00Z"
            })
        ),
    )
    .unwrap();
    let db = tmp.path().join("app.db");
    let mut store = Store::open(&db).unwrap();
    store.sync_rei(&root).unwrap();
    let started = store.snapshot("UTC").unwrap();
    assert_eq!(started.turns.len(), 1);
    assert_eq!(started.turns[0].native_session_id, None);
    let run = WorkKey {
        source: "rei".into(),
        work_id: started.turns[0].session_id.clone(),
    };
    assign(
        &mut store,
        "session",
        std::slice::from_ref(&run),
        link(ISSUE, Some("design")),
    )
    .unwrap();
    writeln!(
        fs::OpenOptions::new().append(true).open(&path).unwrap(),
        "{}",
        json!({
            "id":"end","projectId":"example","runId":"run","sessionId":"conversation","version":1,
            "type":"AGENT_RUN_COMPLETED","timestamp":"2026-11-20T10:10:00Z"
        })
    )
    .unwrap();
    store.sync_rei(&root).unwrap();
    drop(store);

    let mut store = Store::open(&db).unwrap();
    let completed = store.snapshot("UTC").unwrap();
    assert_eq!(completed.turns.len(), 1);
    assert_eq!(completed.turns[0].session_id, run.work_id);
    assert_eq!(
        completed.turns[0].native_session_id.as_deref(),
        Some("conversation")
    );
    assert_eq!(completed.days[0].total_ms, 600000);
    assert_eq!(completed.attribution.assignments.len(), 1);
    assert_eq!(
        completed.attribution.assignments[0].key.work_id,
        run.work_id
    );

    let conversation = WorkKey {
        source: "rei".into(),
        work_id: "native:conversation".into(),
    };
    assign(&mut store, "session", &[conversation], link(OTHER, None)).unwrap();
    assign(
        &mut store,
        "session",
        std::slice::from_ref(&run),
        link(ISSUE, Some("review")),
    )
    .unwrap();
    let edited = store.snapshot_for_display().unwrap().attribution;
    assert_eq!(edited.assignments.len(), 2);
    assert_eq!(
        edited
            .assignments
            .iter()
            .find(|row| row.key.work_id == run.work_id)
            .unwrap()
            .category
            .as_deref(),
        Some("review")
    );
    assign(
        &mut store,
        "session",
        std::slice::from_ref(&run),
        json!({"mode":"clear"}),
    )
    .unwrap();
    let remaining = store.snapshot_for_display().unwrap().attribution;
    assert_eq!(remaining.assignments.len(), 1);
    assert_eq!(remaining.assignments[0].key.work_id, "native:conversation");
    assert!(assign(&mut store, "session", &[run], link(ISSUE, None)).is_err());
}

#[test]
fn links_three_imported_sources_and_retains_assignments_across_rebuilds_and_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let codex = tmp.path().join("codex/sessions");
    let claude = tmp.path().join("claude/project");
    let rei = tmp.path().join("rei/projects/example/events");
    for root in [&codex, &claude, &rei] {
        fs::create_dir_all(root).unwrap();
    }
    let path = codex.join("synthetic.jsonl");
    let cwd = "C:\\synthetic\\alpha";
    let meta = codex_event("session_meta", json!({"id":"codex-session","cwd":cwd}), 0);
    let codex_records = meta.clone()
        + &codex_event(
            "event_msg",
            json!({"type":"task_started","turn_id":"codex-turn"}),
            0,
        )
        + &codex_event(
            "event_msg",
            json!({"type":"task_complete","turn_id":"codex-turn"}),
            10,
        );
    fs::write(&path, &codex_records).unwrap();
    let sid = "550e8400-e29b-41d4-a716-446655440000";
    let claude_records = [("a", "user", 12), ("b", "assistant", 16)]
        .into_iter()
        .map(|(id, kind, minute)| {
            json!({
            "type":kind,"uuid":id,"sessionId":sid,"cwd":cwd,
            "timestamp":format!("2026-11-20T10:{minute:02}:00Z"),"message":{"content":"synthetic"}
        }).to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(claude.join(format!("{sid}.jsonl")), claude_records + "\n").unwrap();
    let rei_records = [
        ("a", "AGENT_RUN_STARTED", "05"),
        ("b", "AGENT_RUN_COMPLETED", "15"),
    ]
    .into_iter()
    .map(|(id, kind, minute)| {
        json!({
            "id":id,"projectId":"example","sessionId":"rei-session","runId":"run",
            "timestamp":format!("2026-11-20T10:{minute}:00Z"),"type":kind,"version":1
        })
        .to_string()
    })
    .collect::<Vec<_>>()
    .join("\n");
    fs::write(rei.join("events.jsonl"), rei_records + "\n").unwrap();
    let db = tmp.path().join("app.db");
    let mut store = Store::open(&db).unwrap();
    let sync = |store: &mut Store| {
        store
            .sync_all_sources(
                codex.parent().unwrap(),
                Some(&tmp.path().join("rei")),
                claude.parent(),
                |_, _| {},
            )
            .unwrap();
    };
    sync(&mut store);
    let before = store.snapshot("UTC").unwrap();
    assert_eq!(
        before
            .turns
            .iter()
            .map(|t| t.source.as_str())
            .collect::<Vec<_>>(),
        ["codex", "rei", "claude"]
    );
    assert_eq!(
        (before.days[0].total_ms, before.days[0].elapsed_ms),
        (24 * 60000, 16 * 60000)
    );
    assert!(before.attribution.assignments.is_empty());

    let key = |i: usize| WorkKey {
        source: before.turns[i].source.clone(),
        work_id: before.turns[i].id.clone(),
    };
    let codex_session = WorkKey {
        source: "codex".into(),
        work_id: before.turns[0].session_id.clone(),
    };
    let rei_session = WorkKey {
        source: "rei".into(),
        work_id: "native:rei-session".into(),
    };
    assign(
        &mut store,
        "session",
        &[codex_session],
        link(
            "https://GitHub.com/Demo/ALPHA/issues/039/#synthetic",
            Some("design"),
        ),
    )
    .unwrap();
    assign(&mut store, "session", &[rei_session], link(ISSUE, None)).unwrap();
    assign(&mut store, "turn", &[key(2)], link(PR, Some("review"))).unwrap();
    parent(&mut store, PR, Some(ISSUE)).unwrap();
    let snapshot = store.snapshot("UTC").unwrap();
    assert_eq!(snapshot.attribution.targets.len(), 2);
    assert_ne!(
        snapshot.attribution.targets[0].id,
        snapshot.attribution.targets[1].id
    );
    assert_eq!(snapshot.attribution.targets[0].owner, "demo");
    assert_eq!(snapshot.attribution.targets[0].repo, "alpha");
    assert_eq!(snapshot.attribution.targets[0].kind, "issue");
    assert_eq!(snapshot.attribution.targets[1].kind, "pr");
    assert_eq!(
        snapshot.attribution.parents[0].issue_id,
        snapshot.attribution.targets[0].id
    );
    assert_eq!(
        snapshot.attribution.parents[0].pr_id,
        snapshot.attribution.targets[1].id
    );
    assert_eq!(
        serde_json::to_value(&snapshot.days).unwrap(),
        serde_json::to_value(&before.days).unwrap()
    );

    // Corrections can move a PR between Issues, detach it, or override its turn separately.
    parent(&mut store, PR, Some(OTHER)).unwrap();
    let changed = store.snapshot_for_display().unwrap().attribution;
    assert_eq!(changed.targets.len(), 3);
    assert_eq!(changed.parents.len(), 1);
    assert_eq!(changed.parents[0].issue_id, changed.targets[2].id);
    parent(&mut store, PR, None).unwrap();
    assert!(store
        .snapshot_for_display()
        .unwrap()
        .attribution
        .parents
        .is_empty());
    parent(&mut store, PR, Some(ISSUE)).unwrap();
    assign(
        &mut store,
        "turn",
        &[key(0), key(1)],
        link(OTHER, Some("implementation")),
    )
    .unwrap();
    assign(&mut store, "turn", &[key(0)], json!({"mode":"exclude"})).unwrap();
    assign(&mut store, "turn", &[key(1)], json!({"mode":"clear"})).unwrap();
    let edited = store.snapshot_for_display().unwrap().attribution;
    assert_eq!(edited.assignments.len(), 4);
    assert!(edited
        .assignments
        .iter()
        .any(|a| a.key.work_id == key(0).work_id && a.target_id.is_none()));
    assert!(!edited
        .assignments
        .iter()
        .any(|a| a.key.work_id == key(1).work_id));

    // A failed bulk edit leaves neither a partially edited turn nor a new target.
    let wire = serde_json::to_value(edited).unwrap();
    assert!(assign(
        &mut store,
        "turn",
        &[
            key(0),
            WorkKey {
                source: "codex".into(),
                work_id: "gone".into()
            }
        ],
        link("https://github.com/demo/gamma/issues/39", None)
    )
    .is_err());
    for invalid in [
        "https://github.com.evil.test/demo/alpha/issues/39",
        "https://demo@github.com/demo/alpha/issues/39",
        "https://github.com/demo/alpha/issues/0",
        "https://github.com/demo/../issues/39",
        "https://github.com/demo/alpha/issues/+39",
        "#39",
    ] {
        assert!(
            assign(&mut store, "turn", &[key(0)], link(invalid, None)).is_err(),
            "{invalid}"
        );
    }
    assert!(parent(&mut store, ISSUE, Some(OTHER)).is_err());
    assert!(parent(&mut store, PR, Some(PR)).is_err());
    assert_eq!(
        serde_json::to_value(store.snapshot_for_display().unwrap().attribution).unwrap(),
        wire
    );
    drop(store);

    let mut store = Store::open(&db).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(
            codex_event(
                "event_msg",
                json!({"type":"task_started","turn_id":"new"}),
                20,
            )
            .as_bytes(),
        )
        .unwrap();
    sync(&mut store);
    assert_eq!(store.snapshot_for_display().unwrap().turns.len(), 4);
    // A file rewrite can remove a turn temporarily. Restoring the same identity reapplies its setting.
    fs::write(&path, &meta).unwrap();
    sync(&mut store);
    assert!(!store
        .snapshot_for_display()
        .unwrap()
        .turns
        .iter()
        .any(|t| t.id == key(0).work_id));
    fs::write(&path, &codex_records).unwrap();
    sync(&mut store);
    let after = store.snapshot_for_display().unwrap();
    assert!(after.turns.iter().any(|t| t.id == key(0).work_id));
    assert_eq!(serde_json::to_value(after.attribution).unwrap(), wire);
}

#[test]
fn v4_upgrade_backs_up_committed_wal_preserves_history_and_rolls_back_on_schema_collision() {
    let tmp = tempfile::tempdir().unwrap();
    for collision in [false, true] {
        let path = tmp.path().join(format!("v4-{collision}.db"));
        drop(Store::open(&path).unwrap());
        let v4 = Connection::open(&path).unwrap();
        v4.execute_batch("PRAGMA wal_autocheckpoint=0;
            DROP TABLE github_pr_parents; DROP TABLE work_assignments; DROP TABLE github_targets;
            DELETE FROM schema_migrations WHERE version=5; PRAGMA user_version=4;
            INSERT INTO settings VALUES('wal_fixture','preserved');
            INSERT INTO projects VALUES('p','/fixture','Fixture','#123456',1000);
            INSERT INTO sessions VALUES('s','p',0,1000);
            INSERT INTO turns VALUES('s:t','s','t','p',0,1000,'completed','synthetic',NULL,'codex',NULL,NULL);
            INSERT INTO activity_intervals VALUES('s:t','p','s:t',0,1000,'completed');").unwrap();
        if collision {
            v4.execute_batch("CREATE TABLE github_pr_parents(unrelated TEXT);")
                .unwrap();
        }
        assert!(path.with_extension("db-wal").is_file());
        let result = Store::open(&path);
        let version = |conn: &Connection| {
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let backup = Connection::open_with_flags(
            path.with_extension("db.before-v5.bak"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap_or_else(|error| {
            panic!(
                "backup unavailable: {error}; migration: {:?}",
                result.as_ref().err()
            )
        });
        assert_eq!(version(&backup), 4);
        assert_eq!(
            backup
                .query_row(
                    "SELECT value FROM settings WHERE key='wal_fixture'",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "preserved"
        );
        if collision {
            assert!(result.is_err());
            assert_eq!(version(&v4), 4);
            assert_eq!(v4.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('github_targets','work_assignments')", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        } else {
            let snapshot = result.unwrap().snapshot("UTC").unwrap();
            assert_eq!(version(&v4), 5);
            assert_eq!(snapshot.turns.len(), 1);
            assert_eq!(snapshot.days[0].total_ms, 1000);
            assert!(snapshot.attribution.assignments.is_empty());
        }
    }
}
