use crate::{
    activity::{aggregate, Day, Interval},
    parser::{parse_line, Event},
};
use rayon::prelude::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
pub(crate) fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub(crate) fn hash(s: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(s.as_ref()))
}
pub(crate) fn mark_activity_dirty(conn: &Connection) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO settings VALUES('_activity_dirty','1')",
        [],
    )
    .map_err(err)?;
    Ok(())
}
#[derive(Serialize)]
pub struct Project {
    pub id: String,
    pub cwd: String,
    pub name: String,
    pub color: String,
}
#[derive(Serialize)]
pub struct Turn {
    pub details: Option<crate::parser::SessionDetails>,
    pub source: String,
    pub native_session_id: Option<String>,
    pub native_turn_id: Option<String>,
    pub id: String,
    pub session_id: String,
    pub turn_id: String,
    pub project_id: String,
    pub start: i64,
    pub end: Option<i64>,
    pub status: String,
    pub prompt: String,
    pub tokens: Option<i64>,
}
#[derive(Serialize)]
pub struct Snapshot {
    pub projects: Vec<Project>,
    pub turns: Vec<Turn>,
    pub attribution: crate::attribution::Attribution,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<Day>,
    pub diagnostics: Vec<String>,
    pub diagnostics_total: i64,
}
#[derive(Serialize)]
pub struct Progress {
    pub files: usize,
    pub bytes_read: u64,
    pub warnings: Vec<String>,
}
pub struct Store {
    pub(crate) conn: Connection,
}
struct Delta {
    path: String,
    offset: u64,
    line: u64,
    head: String,
    head_len: u64,
    identity: String,
    reset: bool,
    session: String,
    events: Vec<(Event, u64, u64)>,
    diagnostics: Vec<String>,
    bytes: u64,
}
#[derive(Clone)]
struct Cursor {
    offset: u64,
    line: u64,
    head: String,
    head_len: u64,
    identity: String,
    session: String,
}
impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_progress(path, || {})
    }
    pub fn open_with_progress(path: &Path, on_migration: impl Fn()) -> Result<Self, String> {
        let mut conn = Connection::open(path).map_err(err)?;
        crate::migrations::migrate(&mut conn, path, on_migration)?;
        let mut store = Self { conn };
        store.rebuild_if_dirty()?;
        Ok(store)
    }
    pub fn get_setting(&self, key: &str) -> Result<Option<String>, String> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key=?", [key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(err)
    }
    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn.execute("INSERT INTO settings VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,value]).map_err(err)?;
        Ok(())
    }
    /// Preserve the original value and replace it atomically, including on retry.
    pub fn reset_setting_with_backup(&self, key: &str, value: &str) -> Result<String, String> {
        let tx = self.conn.unchecked_transaction().map_err(err)?;
        let original: String = tx
            .query_row("SELECT value FROM settings WHERE key=?", [key], |r| {
                r.get(0)
            })
            .map_err(err)?;
        let prefix = format!("_{key}_backup_{}", chrono::Utc::now().timestamp_millis());
        let mut sequence = 0_u64;
        let backup_key = loop {
            let candidate = format!("{prefix}_{sequence}");
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM settings WHERE key=?)",
                    [&candidate],
                    |r| r.get(0),
                )
                .map_err(err)?;
            if !exists {
                break candidate;
            }
            sequence += 1;
        };
        tx.execute(
            "INSERT INTO settings VALUES(?,?)",
            params![backup_key, original],
        )
        .map_err(err)?;
        tx.execute(
            "UPDATE settings SET value=? WHERE key=?",
            params![value, key],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(backup_key)
    }
    pub fn update_project(&self, id: &str, name: &str, color: &str) -> Result<(), String> {
        if name.trim().is_empty()
            || name.chars().count() > 120
            || color.len() != 7
            || !color.starts_with('#')
            || !color[1..].chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err("表示名または色が不正です".into());
        }
        self.conn
            .execute(
                "UPDATE projects SET name=?,color=? WHERE id=?",
                params![name, color, id],
            )
            .map_err(err)?;
        Ok(())
    }
    pub fn sync(&mut self, root: &Path) -> Result<Progress, String> {
        self.sync_progress(root, |_, _| {})
    }
    pub fn sync_sources(
        &mut self,
        codex: &Path,
        rei: Option<&Path>,
        progress: impl Fn(usize, usize),
    ) -> Result<Progress, String> {
        let mut result = match self.sync_progress(codex, &progress) {
            Ok(p) => {
                self.source_diagnostic(codex, None)?;
                p
            }
            Err(e) => {
                self.source_diagnostic(codex, Some(&e))?;
                Progress {
                    files: 0,
                    bytes_read: 0,
                    warnings: vec![format!("Codex: {e}")],
                }
            }
        };
        if let Some(root) = rei {
            progress(0, 1);
            match self.sync_rei(root) {
                Ok(p) => {
                    self.source_diagnostic(root, None)?;
                    result.files += p.files;
                    result.bytes_read += p.bytes_read;
                    result.warnings.extend(p.warnings);
                }
                Err(e) => {
                    self.source_diagnostic(root, Some(&e))?;
                    result.warnings.push(format!("れい: {e}"));
                }
            }
        }
        progress(result.files, result.files);
        Ok(result)
    }
    pub fn sync_all_sources(
        &mut self,
        codex: &Path,
        rei: Option<&Path>,
        claude: Option<&Path>,
        progress: impl Fn(usize, usize),
    ) -> Result<Progress, String> {
        let mut result = self.sync_sources(codex, rei, &progress)?;
        if let Some(root) = claude {
            match self.sync_claude_progress(root, &progress) {
                Ok(p) => {
                    result.files += p.files;
                    result.bytes_read += p.bytes_read;
                    self.source_diagnostic(root, if p.warnings.is_empty() { None } else { Some("Claude Code: ログの探索中に警告がありました。指定した projects ディレクトリを確認してください") })?;
                    result.warnings.extend(p.warnings);
                }
                Err(e) => {
                    self.source_diagnostic(root, Some(&e))?;
                    result.warnings.push(format!("Claude Code: {e}"));
                }
            }
        }
        progress(result.files, result.files);
        Ok(result)
    }
    pub fn sync_progress(
        &mut self,
        root: &Path,
        progress: impl Fn(usize, usize),
    ) -> Result<Progress, String> {
        if !root.is_dir() {
            return Err("ログディレクトリが見つかりません".into());
        }
        let mut files: Vec<PathBuf> = vec![];
        let mut warnings = vec![];
        let roots: Vec<PathBuf> = ["sessions", "archived_sessions"]
            .iter()
            .map(|name| root.join(name))
            .filter(|p| p.is_dir())
            .collect();
        let roots = if roots.is_empty() {
            vec![root.to_path_buf()]
        } else {
            roots
        };
        for e in roots
            .iter()
            .flat_map(|root| walkdir::WalkDir::new(root).follow_links(false))
        {
            match e {
                Ok(e)
                    if e.file_type().is_file()
                        && e.path().extension().is_some_and(|x| x == "jsonl") =>
                {
                    files.push(e.into_path())
                }
                Err(e) => {
                    warnings.push(format!("Codex: ディレクトリを読み取れません: {e}"));
                    self.conn
                        .execute(
                            "INSERT OR REPLACE INTO diagnostics VALUES(?,?)",
                            params![
                                e.path()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_default(),
                                "ディレクトリを読み取れません"
                            ],
                        )
                        .map_err(err)?;
                }
                _ => {}
            }
        }
        self.sync_files(files, warnings, progress, false)
    }
    pub fn sync_claude(&mut self, root: &Path) -> Result<Progress, String> {
        self.sync_claude_progress(root, |_, _| {})
    }
    pub fn sync_claude_progress(
        &mut self,
        root: &Path,
        progress: impl Fn(usize, usize),
    ) -> Result<Progress, String> {
        let (files, warnings) = crate::claude::discover(root)?;
        self.sync_files(files, warnings, progress, true)
    }
    fn sync_files(
        &mut self,
        mut files: Vec<PathBuf>,
        mut warnings: Vec<String>,
        progress: impl Fn(usize, usize),
        claude: bool,
    ) -> Result<Progress, String> {
        let label = if claude { "Claude Code" } else { "Codex" };
        files.sort();
        let mut bytes_read = 0;
        let total = files.len();
        let mut cursors: BTreeMap<String, Cursor> = BTreeMap::new();
        {
            let mut q = self
                .conn
                .prepare(
                    "SELECT path,offset,line,head,head_len,identity,session_id FROM sync_state",
                )
                .map_err(err)?;
            for r in q
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        Cursor {
                            offset: r.get::<_, i64>(1)? as u64,
                            line: r.get::<_, i64>(2)? as u64,
                            head: r.get(3)?,
                            head_len: r.get::<_, i64>(4)? as u64,
                            identity: r.get(5)?,
                            session: r.get(6)?,
                        },
                    ))
                })
                .map_err(err)?
            {
                let (p, c) = r.map_err(err)?;
                cursors.insert(p, c);
            }
        }
        // A moved file retains its creation identity and prefix. Transfer its cursor
        // only when the old pathname no longer exists (copies still deduplicate events).
        for path in &files {
            let new_path = path.display().to_string();
            if cursors.contains_key(&new_path) {
                continue;
            }
            let Ok(meta) = path.metadata() else { continue };
            let identity = file_identity(&meta);
            let candidate = cursors.iter().find_map(|(old, c)| {
                if Path::new(old).exists()
                    || c.identity.split('|').next() != identity.split('|').next()
                    || meta.len() < c.offset
                {
                    return None;
                }
                let mut bytes = vec![0; c.head_len as usize];
                let mut f = File::open(path).ok()?;
                f.read_exact(&mut bytes).ok()?;
                (hash(&bytes) == c.head).then(|| (old.clone(), c.clone()))
            });
            if let Some((old, cursor)) = candidate {
                let tx = self.conn.transaction().map_err(err)?;
                tx.execute(
                    "UPDATE sync_state SET path=? WHERE path=?",
                    params![new_path, old],
                )
                .map_err(err)?;
                tx.execute(
                    "UPDATE event_sources SET path=? WHERE path=?",
                    params![new_path, old],
                )
                .map_err(err)?;
                tx.execute(
                    "UPDATE diagnostics SET path=? WHERE path=?",
                    params![new_path, old],
                )
                .map_err(err)?;
                tx.commit().map_err(err)?;
                cursors.remove(&old);
                cursors.insert(new_path, cursor);
            }
        }
        // Four files at a time bounds cross-session memory while parsing concurrently.
        for (batch_index, batch) in files.chunks(4).enumerate() {
            let deltas: Vec<_> = batch
                .par_iter()
                .map(|p| read_delta(p, cursors.get(&p.display().to_string()), claude))
                .collect();
            for (p, result) in batch.iter().zip(deltas) {
                let d = match result {
                    Ok(d) => d,
                    Err(e) => {
                        warnings.push(format!("{label}: {}: {e}", p.display()));
                        self.conn
                            .execute(
                                "INSERT OR REPLACE INTO diagnostics VALUES(?,?)",
                                params![p.display().to_string(), e],
                            )
                            .map_err(err)?;
                        continue;
                    }
                };
                bytes_read += d.bytes;
                if d.bytes == 0 && !d.reset {
                    continue;
                }
                let tx = self.conn.transaction().map_err(err)?;
                if d.reset {
                    tx.execute("DELETE FROM event_sources WHERE path=?", [&d.path])
                        .map_err(err)?;
                }
                for (event, offset, line) in &d.events {
                    let json = serde_json::to_string(event).map_err(err)?;
                    let id = hash(format!("{}:{}", d.session, json));
                    tx.execute(
                        "INSERT OR IGNORE INTO events VALUES(?,?,?,?)",
                        params![id, d.session, event.timestamp, json],
                    )
                    .map_err(err)?;
                    tx.execute(
                        "INSERT OR REPLACE INTO event_sources VALUES(?,?,?,?)",
                        params![id, d.path, *offset as i64, *line as i64],
                    )
                    .map_err(err)?;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO sync_state VALUES(?,?,?,?,?,?,?,?)",
                    params![
                        d.path,
                        d.offset as i64,
                        d.line as i64,
                        d.head,
                        d.head_len as i64,
                        d.identity,
                        d.session,
                        chrono::Utc::now().timestamp_millis(),
                    ],
                )
                .map_err(err)?;
                // Diagnostics contain only classification/offset, never raw log content.
                if !d.diagnostics.is_empty() {
                    tx.execute(
                        "INSERT OR REPLACE INTO diagnostics VALUES(?,?)",
                        params![d.path, d.diagnostics.join("\n")],
                    )
                    .map_err(err)?;
                } else if d.reset {
                    tx.execute("DELETE FROM diagnostics WHERE path=?", [&d.path])
                        .map_err(err)?;
                }
                tx.execute("DELETE FROM events WHERE NOT EXISTS(SELECT 1 FROM event_sources WHERE event_id=events.id) AND NOT EXISTS(SELECT 1 FROM rei_event_sources WHERE event_id=events.id)",[]).map_err(err)?;
                mark_activity_dirty(&tx)?;
                tx.commit().map_err(err)?;
            }
            progress(((batch_index + 1) * 4).min(total), total);
        }
        self.rebuild_if_dirty()?;
        Ok(Progress {
            files: total,
            bytes_read,
            warnings,
        })
    }
    pub(crate) fn rebuild_if_dirty(&mut self) -> Result<(), String> {
        if self.get_setting("_activity_dirty")?.is_some() {
            self.rebuild()?;
        }
        Ok(())
    }
    fn rebuild(&mut self) -> Result<(), String> {
        let events: Vec<(String, String, Event)> = {
            let mut q = self
                .conn
                .prepare("SELECT id,session_id,event FROM events ORDER BY ts,rowid")
                .map_err(err)?;
            let rows = q
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(err)?;
            let mut result = vec![];
            for row in rows {
                let (id, s, json) = row.map_err(err)?;
                result.push((id, s, serde_json::from_str(&json).map_err(err)?));
            }
            result
        };
        let tx = self.conn.transaction().map_err(err)?;
        tx.execute("DELETE FROM activity_intervals", [])
            .map_err(err)?;
        tx.execute("DELETE FROM turns", []).map_err(err)?;
        tx.execute("DELETE FROM sessions", []).map_err(err)?;
        let mut cwd: BTreeMap<String, String> = BTreeMap::new();
        let mut active: BTreeMap<String, String> = BTreeMap::new();
        let mut turns: BTreeMap<String, Turn> = BTreeMap::new();
        let mut pending: BTreeMap<String, String> = BTreeMap::new();
        for (sid, e) in crate::claude::activity_events(events) {
            let dir = cwd.entry(sid.clone()).or_insert_with(|| "(unknown)".into());
            if let Some(d) = &e.cwd {
                *dir = normalize_path(d);
            }
            let pid = hash(dir.as_bytes());
            let name = e
                .project_name
                .as_deref()
                .unwrap_or_else(|| dir.rsplit('/').find(|s| !s.is_empty()).unwrap_or("Unknown"));
            const COLORS: [&str; 8] = [
                "#14b8a6", "#818cf8", "#f59e0b", "#f472b6", "#38bdf8", "#a3e635", "#fb923c",
                "#c084fc",
            ];
            let color = COLORS[usize::from_str_radix(&pid[..2], 16).unwrap_or(0) % COLORS.len()];
            tx.execute("INSERT INTO projects VALUES(?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET last_seen=MAX(last_seen,excluded.last_seen)",params![pid,dir.as_str(),name,color,e.timestamp]).map_err(err)?;
            tx.execute("INSERT INTO sessions VALUES(?,?,?,?) ON CONFLICT(id) DO UPDATE SET start=MIN(start,excluded.start),last_event=MAX(last_event,excluded.last_event)",params![sid,pid,e.timestamp,e.timestamp]).map_err(err)?;
            let tid = e.turn_id.clone().or_else(|| active.get(&sid).cloned());
            if e.kind == "start" {
                let tid = e
                    .turn_id
                    .unwrap_or_else(|| format!("legacy-{}", e.timestamp));
                let id = format!("{sid}:{tid}");
                active.insert(sid.clone(), tid.clone());
                turns.entry(id.clone()).or_insert(Turn {
                    details: e.details,
                    source: e.source.unwrap_or_else(|| "codex".into()),
                    native_session_id: e.native_session_id,
                    native_turn_id: e.native_turn_id,
                    id,
                    session_id: sid.clone(),
                    turn_id: tid,
                    project_id: pid,
                    start: e.timestamp,
                    end: None,
                    status: "unknown".into(),
                    prompt: e.text.or_else(|| pending.remove(&sid)).unwrap_or_default(),
                    tokens: None,
                });
            } else if let Some(tid) = tid {
                if let Some(t) = turns.get_mut(&format!("{sid}:{tid}")) {
                    match e.kind.as_str() {
                        "context" => t.project_id = pid,
                        "prompt" => {
                            if let Some(text) = e.text {
                                t.prompt = text;
                            }
                        }
                        "tokens" => t.tokens = e.tokens,
                        "completed" | "failed" | "interrupted" if e.timestamp >= t.start => {
                            if t.native_session_id.is_none() {
                                t.native_session_id = e.native_session_id;
                            }
                            if t.native_turn_id.is_none() {
                                t.native_turn_id = e.native_turn_id;
                            }
                            if let Some(text) = e.text.filter(|s| !s.is_empty()) {
                                t.prompt = text;
                            }
                            t.end = Some(e.timestamp);
                            t.status = e.kind;
                            if active.get(&sid) == Some(&t.turn_id) {
                                active.remove(&sid);
                            }
                        }
                        _ => {}
                    }
                } else if e.kind == "prompt" {
                    if let Some(text) = e.text {
                        pending.insert(sid, text);
                    }
                }
            } else if e.kind == "prompt" {
                if let Some(text) = e.text {
                    pending.insert(sid, text);
                }
            }
        }
        for t in turns.values() {
            tx.execute(
                "INSERT INTO turns VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                params![
                    t.id,
                    t.session_id,
                    t.turn_id,
                    t.project_id,
                    t.start,
                    t.end,
                    t.status,
                    t.prompt,
                    t.tokens,
                    t.source,
                    t.native_session_id,
                    t.native_turn_id
                ],
            )
            .map_err(err)?;
            tx.execute(
                "INSERT INTO activity_intervals VALUES(?,?,?,?,?,?)",
                params![t.id, t.project_id, t.id, t.start, t.end, t.status],
            )
            .map_err(err)?;
        }
        tx.execute("DELETE FROM settings WHERE key='_activity_dirty'", [])
            .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(())
    }
    pub fn snapshot(&self, timezone: &str) -> Result<Snapshot, String> {
        self.read_snapshot(Some(timezone))
    }
    /// Calendars compute filtered daily totals in the frontend.
    pub fn snapshot_for_display(&self) -> Result<Snapshot, String> {
        self.read_snapshot(None)
    }
    fn read_snapshot(&self, timezone: Option<&str>) -> Result<Snapshot, String> {
        let mut q=self.conn.prepare("SELECT id,cwd,name,color FROM projects WHERE EXISTS(SELECT 1 FROM turns WHERE project_id=projects.id) ORDER BY name").map_err(err)?;
        let projects = q
            .query_map([], |r| {
                Ok(Project {
                    id: r.get(0)?,
                    cwd: r.get(1)?,
                    name: r.get(2)?,
                    color: r.get(3)?,
                })
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        // Scan each relevant session once instead of rescanning its events for every turn.
        // Keep the first event in timestamp order, matching the former LIMIT 1 lookup.
        let mut metadata = self.conn.prepare("SELECT e.session_id,json_extract(e.event,'$.turn_id'),json_extract(e.event,'$.details') FROM (SELECT DISTINCT session_id FROM turns WHERE source='claude') c JOIN events e ON e.session_id=c.session_id ORDER BY e.session_id,e.ts").map_err(err)?;
        let mut details: BTreeMap<(String, String), Option<crate::parser::SessionDetails>> =
            BTreeMap::new();
        for row in metadata
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(err)?
        {
            let (session, turn, value) = row.map_err(err)?;
            if let Some(turn) = turn {
                details
                    .entry((session, turn))
                    .or_insert_with(|| value.and_then(|s| serde_json::from_str(&s).ok()));
            }
        }
        let mut q=self.conn.prepare("SELECT id,session_id,turn_id,project_id,start,end,status,prompt,tokens,source,native_session_id,native_turn_id FROM turns ORDER BY start").map_err(err)?;
        let turns = q
            .query_map([], |r| {
                let session_id: String = r.get(1)?;
                let turn_id: String = r.get(2)?;
                let source: String = r.get(9)?;
                Ok(Turn {
                    details: if source == "claude" {
                        details
                            .remove(&(session_id.clone(), turn_id.clone()))
                            .flatten()
                    } else {
                        None
                    },
                    source,
                    native_session_id: r.get(10)?,
                    native_turn_id: r.get(11)?,
                    id: r.get(0)?,
                    session_id,
                    turn_id,
                    project_id: r.get(3)?,
                    start: r.get(4)?,
                    end: r.get(5)?,
                    status: r.get(6)?,
                    prompt: r.get(7)?,
                    tokens: r.get(8)?,
                })
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        let days = if let Some(timezone) = timezone {
            let intervals = turns
                .iter()
                .map(|t| Interval {
                    project_id: t.project_id.clone(),
                    start: t.start,
                    end: t.end,
                })
                .collect::<Vec<_>>();
            aggregate(&intervals, timezone)?
        } else {
            vec![]
        };
        let diagnostics_total = self
            .conn
            .query_row("SELECT COUNT(*) FROM diagnostics", [], |r| r.get(0))
            .map_err(err)?;
        let mut q = self
            .conn
            .prepare("SELECT path,message FROM diagnostics ORDER BY path LIMIT 200")
            .map_err(err)?;
        let diagnostics = q
            .query_map([], |r| {
                Ok(format!(
                    "{}: {}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?
                ))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(Snapshot {
            projects,
            turns,
            attribution: crate::attribution::Attribution::read(&self.conn)?,
            days,
            diagnostics,
            diagnostics_total,
        })
    }
    pub fn source_excerpt(&self, turn_id: &str) -> Result<String, String> {
        let source: String = self
            .conn
            .query_row("SELECT source FROM turns WHERE id=?", [turn_id], |r| {
                r.get(0)
            })
            .map_err(err)?;
        if source == "claude" {
            let (path, event): (String, String) = self.conn.query_row(
                "SELECT es.path,e.event FROM events e JOIN event_sources es ON es.event_id=e.id JOIN turns t ON t.session_id=e.session_id WHERE t.id=? AND json_extract(e.event,'$.turn_id')=t.turn_id LIMIT 1",
                [turn_id], |r| Ok((r.get(0)?,r.get(1)?))).map_err(err)?;
            return Ok(format!(
                "{path}\n{event}\n会話本文・ツール入出力は保存していません"
            ));
        }
        if let Some(excerpt) = self.rei_excerpt(turn_id)? {
            return Ok(excerpt);
        }
        let (path,offset):(String,i64)=self.conn.query_row("SELECT es.path,es.offset FROM event_sources es JOIN events e ON e.id=es.event_id JOIN turns t ON t.session_id=e.session_id WHERE t.id=? AND e.ts>=t.start ORDER BY e.ts LIMIT 1",[turn_id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(err)?;
        let mut f = File::open(&path).map_err(err)?;
        f.seek(SeekFrom::Start(offset as u64)).map_err(err)?;
        let mut bytes = vec![];
        f.take(65536).read_to_end(&mut bytes).map_err(err)?;
        Ok(format!(
            "{path}\nbyte {offset}\n{}",
            String::from_utf8_lossy(&bytes)
        ))
    }
}
pub fn normalize_path(path: &str) -> String {
    let p = path.replace('\\', "/");
    let p = p.trim_end_matches('/');
    if p.as_bytes().get(1) == Some(&b':') {
        p.to_lowercase()
    } else {
        p.to_string()
    }
}
fn file_identity(meta: &std::fs::Metadata) -> String {
    format!(
        "{:?}|{:?}|{}",
        meta.created().ok(),
        meta.modified().ok(),
        meta.len()
    )
}
fn read_delta(path: &Path, previous: Option<&Cursor>, claude: bool) -> Result<Delta, String> {
    if claude {
        crate::claude::validate_file(path)?;
    }
    let file = File::open(path).map_err(err)?;
    let meta = file.metadata().map_err(err)?;
    let len = meta.len();
    if claude && len > 256 * 1024 * 1024 {
        return Err("transcript exceeds 256 MiB limit".into());
    }
    let identity = file_identity(&meta);
    let mut reader = BufReader::new(file);
    let old_head_len = previous.map_or(0, |c| c.head_len);
    let mut old_head = vec![0; old_head_len.min(len) as usize];
    reader.read_exact(&mut old_head).map_err(err)?;
    let reset = previous.is_none_or(|c| {
        len < c.offset
            || identity.split('|').next() != c.identity.split('|').next()
            || (len == c.offset && identity != c.identity)
            || hash(&old_head) != c.head
    });
    reader.seek(SeekFrom::Start(0)).map_err(err)?;
    let head_len = len.min(4096);
    let mut head = vec![0; head_len as usize];
    reader.read_exact(&mut head).map_err(err)?;
    let mut offset = if reset {
        0
    } else {
        previous.map_or(0, |c| c.offset)
    };
    let start_offset = offset;
    let mut line = if reset {
        0
    } else {
        previous.map_or(0, |c| c.line)
    };
    reader.seek(SeekFrom::Start(offset)).map_err(err)?;
    let mut events = vec![];
    let mut diagnostics = vec![];
    let mut skipped = 0;
    let mut session = if reset {
        String::new()
    } else {
        previous.map_or(String::new(), |c| c.session.clone())
    };
    // Read a stable-length snapshot; appends are picked up next time.
    let mut reader = reader.take(len - offset);
    loop {
        if claude && (offset - start_offset >= 8 * 1024 * 1024 || events.len() >= 10000) {
            break;
        }
        let before = offset;
        let mut buf = Vec::new();
        let mut limited = (&mut reader).take(1048577);
        let n = limited.read_until(b'\n', &mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        if buf.last() != Some(&b'\n') {
            if n > 1048576 {
                let mut discard = vec![];
                let mut terminated = false;
                loop {
                    discard.clear();
                    let n = (&mut reader)
                        .take(65536)
                        .read_until(b'\n', &mut discard)
                        .map_err(err)?;
                    offset += n as u64;
                    if discard.last() == Some(&b'\n') {
                        terminated = true;
                        break;
                    }
                    if n == 0 {
                        break;
                    }
                }
                if !terminated {
                    offset = before;
                    break;
                }
                offset += buf.len() as u64;
                line += 1;
                if diagnostics.len() < 20 {
                    diagnostics.push(format!("line {line}: oversized line skipped"));
                }
                continue;
            }
            break; // Incomplete tail: retain offset until newline arrives.
        }
        offset += n as u64;
        line += 1;
        match std::str::from_utf8(&buf)
            .map_err(|_| "invalid UTF-8".to_string())
            .and_then(|raw| {
                if claude {
                    crate::claude::parse_line(raw, path)
                } else {
                    parse_line(raw)
                }
            }) {
            Ok(Some(e)) => {
                if e.text_truncated && diagnostics.len() < 20 {
                    diagnostics.push(format!("line {line}, byte {before}: 依頼文は16,384文字まで保存しました（以降を省略）"));
                }
                if let Some(s) = &e.session_id {
                    session = s.clone();
                }
                events.push((e, before, line));
            }
            Ok(None) => skipped += 1,
            Err(e) => {
                if diagnostics.len() < 20 {
                    diagnostics.push(format!("line {line}, byte {before}: {e}"));
                }
            }
        }
    }
    if skipped > 0 {
        diagnostics.push(format!("{skipped} non-activity / unknown events skipped"));
    }
    if session.is_empty() {
        if events.is_empty() {
            session = format!("unidentified-{}", hash(&head));
        } else {
            return Err("session_meta with session id required".into());
        }
    }
    Ok(Delta {
        path: path.display().to_string(),
        offset,
        line,
        head: hash(&head),
        head_len,
        identity,
        reset,
        session,
        events,
        diagnostics,
        bytes: offset - start_offset,
    })
}
