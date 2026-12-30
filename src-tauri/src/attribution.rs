use crate::store::{err, Store};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct GithubTarget {
    pub id: i64,
    pub owner: String,
    pub repo: String,
    pub kind: String,
    pub number: u32,
}

impl GithubTarget {
    fn parse(url: &str) -> Result<Self, String> {
        let invalid = || {
            "https://github.com/所有者/リポジトリ/issues/番号 または /pull/番号 の URL を入力してください。".to_string()
        };
        let (scheme, rest) = url.trim().split_once("://").ok_or_else(invalid)?;
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let [host, owner, repo, kind, number]: [&str; 5] = rest
            .strip_suffix('/')
            .unwrap_or(rest)
            .split('/')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| invalid())?;
        if !scheme.eq_ignore_ascii_case("https")
            || !host.eq_ignore_ascii_case("github.com")
            || owner.is_empty()
            || owner.len() > 39
            || owner.starts_with('-')
            || owner.ends_with('-')
            || !owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || repo.is_empty()
            || repo.len() > 100
            || matches!(repo, "." | "..")
            || !repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        let kind = match kind {
            "issues" => "issue",
            "pull" => "pr",
            _ => return Err(invalid()),
        };
        let number = number
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(invalid)?;
        Ok(Self {
            id: 0,
            owner: owner.to_ascii_lowercase(),
            repo: repo.to_ascii_lowercase(),
            kind: kind.into(),
            number,
        })
    }

    fn register(&self, conn: &Connection) -> Result<i64, String> {
        let key = params![self.owner, self.repo, self.kind, self.number];
        conn.execute(
            "INSERT INTO github_targets(owner,repo,kind,number) VALUES(?,?,?,?)
             ON CONFLICT(owner,repo,kind,number) DO NOTHING",
            key,
        )
        .map_err(err)?;
        conn.query_row(
            "SELECT id FROM github_targets WHERE owner=? AND repo=? AND kind=? AND number=?",
            key,
            |r| r.get(0),
        )
        .map_err(err)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkScope {
    Session,
    Turn,
}

impl WorkScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Turn => "turn",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct WorkKey {
    pub source: String,
    pub work_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkCategory {
    Design,
    Implementation,
    Review,
}

impl WorkCategory {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Design => "design",
            Self::Implementation => "implementation",
            Self::Review => "review",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AssignmentChange {
    Link {
        url: String,
        category: Option<WorkCategory>,
    },
    Exclude,
    Clear,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttributionEdit {
    Assign {
        scope: WorkScope,
        keys: Vec<WorkKey>,
        change: AssignmentChange,
    },
    SetParent {
        pr_url: String,
        issue_url: Option<String>,
    },
}

#[derive(Serialize)]
pub struct WorkAssignment {
    pub scope: String,
    #[serde(flatten)]
    pub key: WorkKey,
    pub target_id: Option<i64>,
    pub category: Option<String>,
}

#[derive(Serialize)]
pub struct PrParent {
    pub pr_id: i64,
    pub issue_id: i64,
}

#[derive(Serialize)]
pub struct Attribution {
    pub targets: Vec<GithubTarget>,
    pub assignments: Vec<WorkAssignment>,
    pub parents: Vec<PrParent>,
}

impl Attribution {
    pub(crate) fn read(conn: &Connection) -> Result<Self, String> {
        let mut targets = conn
            .prepare("SELECT id,owner,repo,kind,number FROM github_targets ORDER BY id")
            .map_err(err)?;
        let mut assignments = conn
            .prepare("SELECT scope,source,work_id,target_id,category FROM work_assignments")
            .map_err(err)?;
        let mut parents = conn
            .prepare("SELECT pr_id,issue_id FROM github_pr_parents ORDER BY pr_id")
            .map_err(err)?;
        let targets = targets
            .query_map([], |r| {
                Ok(GithubTarget {
                    id: r.get(0)?,
                    owner: r.get(1)?,
                    repo: r.get(2)?,
                    kind: r.get(3)?,
                    number: r.get(4)?,
                })
            })
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        let assignments = assignments
            .query_map([], |r| {
                Ok(WorkAssignment {
                    scope: r.get(0)?,
                    key: WorkKey {
                        source: r.get(1)?,
                        work_id: r.get(2)?,
                    },
                    target_id: r.get(3)?,
                    category: r.get(4)?,
                })
            })
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        let parents = parents
            .query_map([], |r| {
                Ok(PrParent {
                    pr_id: r.get(0)?,
                    issue_id: r.get(1)?,
                })
            })
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        Ok(Self {
            targets,
            assignments,
            parents,
        })
    }
}

impl Store {
    pub fn edit_attribution(&mut self, edit: AttributionEdit) -> Result<(), String> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        match edit {
            AttributionEdit::Assign {
                scope,
                keys,
                change,
            } => {
                if keys.is_empty() {
                    return Err("紐付けを変更する作業を選択してください。".into());
                }
                let (target, category) = match &change {
                    AssignmentChange::Link { url, category } => (
                        Some(GithubTarget::parse(url)?.register(&tx)?),
                        category.as_ref().map(WorkCategory::as_str),
                    ),
                    AssignmentChange::Exclude if matches!(scope, WorkScope::Session) => {
                        return Err(
                            "セッションの紐付けを解除するには既定の設定を削除してください。".into(),
                        );
                    }
                    _ => (None, None),
                };
                let live = match scope {
                    WorkScope::Session => {
                        // A Rei run setting saved before the conversation was known
                        // stays editable after a later event supplies the ID.
                        "SELECT EXISTS(SELECT 1 FROM turns t WHERE t.source=?1 AND (
                            CASE WHEN t.source='rei' AND t.native_session_id IS NOT NULL
                                 THEN 'native:' || t.native_session_id ELSE t.session_id END=?2
                            OR (t.source='rei' AND t.session_id=?2 AND EXISTS(
                                SELECT 1 FROM work_assignments
                                WHERE scope='session' AND source=t.source AND work_id=t.session_id))
                        ))"
                    }
                    WorkScope::Turn => "SELECT EXISTS(SELECT 1 FROM turns WHERE source=? AND id=?)",
                };
                let mut exists = tx.prepare(live).map_err(err)?;
                let mut write = tx.prepare(match change {
                    AssignmentChange::Clear =>
                        "DELETE FROM work_assignments WHERE scope=?1 AND source=?2 AND work_id=?3",
                    _ => "INSERT INTO work_assignments VALUES(?1,?2,?3,?4,?5)
                         ON CONFLICT(scope,source,work_id) DO UPDATE SET target_id=excluded.target_id,category=excluded.category",
                }).map_err(err)?;
                for key in keys {
                    let present: bool = exists
                        .query_row(params![key.source, key.work_id], |r| r.get(0))
                        .map_err(err)?;
                    if !present {
                        return Err(
                            "対象の作業が見つかりません。同期後に詳細を開き直してください。".into(),
                        );
                    }
                    if matches!(change, AssignmentChange::Clear) {
                        write
                            .execute(params![scope.as_str(), key.source, key.work_id])
                            .map_err(err)?;
                    } else {
                        write
                            .execute(params![
                                scope.as_str(),
                                key.source,
                                key.work_id,
                                target,
                                category
                            ])
                            .map_err(err)?;
                    }
                }
            }
            AttributionEdit::SetParent { pr_url, issue_url } => {
                let pr = GithubTarget::parse(&pr_url)?;
                let issue = issue_url.as_deref().map(GithubTarget::parse).transpose()?;
                if pr.kind != "pr" || issue.as_ref().is_some_and(|issue| issue.kind != "issue") {
                    return Err("PR の集計先には Issue の URL を指定してください。".into());
                }
                if let Some(issue) = issue {
                    tx.execute(
                        "INSERT INTO github_pr_parents(pr_id,issue_id) VALUES(?,?)
                         ON CONFLICT(pr_id) DO UPDATE SET issue_id=excluded.issue_id",
                        params![pr.register(&tx)?, issue.register(&tx)?],
                    )
                    .map_err(err)?;
                } else {
                    tx.execute(
                        "DELETE FROM github_pr_parents WHERE pr_id=(
                          SELECT id FROM github_targets WHERE owner=? AND repo=? AND kind='pr' AND number=?)",
                        params![pr.owner,pr.repo,pr.number],
                    ).map_err(err)?;
                }
            }
        }
        tx.commit().map_err(err)
    }
}
