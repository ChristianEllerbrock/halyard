//! SQLite persistence. Synchronous (rusqlite) behind a mutex; calls are short.

use crate::model::{
    AgentEvent, AgentEventKind, AgentMode, Difficulty, Project, ProjectId, Task, TaskId, TaskState,
    Workspace, WorkspaceId,
};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{OptionalExtension, Row, params};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid value: {0}")]
    Invalid(String),
}

pub type StoreResult<T> = Result<T, StoreError>;

/// Who runs, or last ran, a task.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// The Halyard process that started it.
    pub owner: String,
    /// The agent's process and when it started; `None` before it runs.
    pub agent: Option<(u32, String)>,
}

pub struct Store {
    conn: Mutex<rusqlite::Connection>,
    /// The database's file; `None` in memory.
    path: Option<PathBuf>,
}

/// Ordered migrations; entry `i` brings the schema to `user_version = i + 1`.
const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root TEXT NOT NULL,
    orchestrator_agent TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    agent TEXT NOT NULL,
    mode TEXT NOT NULL,
    state TEXT NOT NULL,
    branch TEXT,
    worktree TEXT,
    session_id TEXT,
    depends_on TEXT NOT NULL,
    result TEXT,
    error TEXT,
    cost_usd REAL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX idx_tasks_project_id ON tasks(project_id);
CREATE TABLE events (
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    at TEXT NOT NULL,
    kind TEXT NOT NULL,
    PRIMARY KEY (task_id, seq)
);
"#,
    "ALTER TABLE tasks ADD COLUMN merged_commit TEXT;",
    "ALTER TABLE tasks ADD COLUMN tokens INTEGER;",
    "ALTER TABLE tasks ADD COLUMN model TEXT;",
    "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    // Per-project task numbers; existing tasks are numbered in creation order.
    "ALTER TABLE tasks ADD COLUMN number INTEGER NOT NULL DEFAULT 0;
     UPDATE tasks SET number = (
        SELECT COUNT(*) FROM tasks t2
        WHERE t2.project_id = tasks.project_id
          AND (t2.created_at < tasks.created_at
               OR (t2.created_at = tasks.created_at AND t2.id <= tasks.id)));",
    "ALTER TABLE tasks ADD COLUMN difficulty TEXT;",
    // Workspaces: projects worked on together. A task remembers which one created it (no
    // foreign key: it may outlive the workspace).
    "CREATE TABLE workspaces (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        orchestrator_agent TEXT NOT NULL,
        created_at TEXT NOT NULL
     );
     CREATE TABLE workspace_projects (
        workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        PRIMARY KEY (workspace_id, project_id)
     );
     ALTER TABLE tasks ADD COLUMN workspace_id TEXT;",
    // The latest run of a task: the Halyard process it belongs to, and its agent's process.
    "CREATE TABLE runs (
        task_id TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
        owner TEXT NOT NULL,
        pid INTEGER,
        started TEXT
    );",
    // The user's note a task came from (JSON).
    "ALTER TABLE tasks ADD COLUMN note TEXT;",
    // The project branch a task starts from and is merged into.
    "ALTER TABLE tasks ADD COLUMN base TEXT;",
    // The project branch's commit before the merge (a fast-forward has no merge commit).
    "ALTER TABLE tasks ADD COLUMN merged_from TEXT;",
    // A task held back: nothing starts it by itself.
    "ALTER TABLE tasks ADD COLUMN held INTEGER NOT NULL DEFAULT 0;",
];

const TASK_COLUMNS: &str = "id, project_id, title, description, agent, mode, state, branch, \
    worktree, session_id, depends_on, result, error, cost_usd, created_at, updated_at, \
    merged_commit, tokens, model, number, difficulty, workspace_id, note, base, \
    merged_from, held";

fn conv_err<E>(idx: usize, e: E) -> rusqlite::Error
where
    E: std::error::Error + Send + Sync + 'static,
{
    rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e))
}

fn ts(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_ts(idx: usize, s: &str) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| conv_err(idx, e))
}

fn enum_to_string<T: serde::Serialize>(v: &T) -> StoreResult<String> {
    match serde_json::to_value(v)? {
        serde_json::Value::String(s) => Ok(s),
        other => Ok(other.to_string()),
    }
}

fn enum_from_string<T: serde::de::DeserializeOwned>(idx: usize, s: String) -> rusqlite::Result<T> {
    serde_json::from_value(serde_json::Value::String(s)).map_err(|e| conv_err(idx, e))
}

fn parse_id<T: std::str::FromStr<Err = uuid::Error>>(idx: usize, s: &str) -> rusqlite::Result<T> {
    s.parse().map_err(|e| conv_err(idx, e))
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Several writes that belong together (see [`Store::apply`]).
#[derive(Default)]
pub struct Change<'a> {
    pub projects: &'a [Project],
    /// Created or replaced, with its projects in the given order.
    pub workspace: Option<&'a Workspace>,
    /// Removed; its projects stay.
    pub deleted: &'a [WorkspaceId],
    /// Removed, with their tasks and those tasks' events.
    pub deleted_projects: &'a [ProjectId],
    /// Settings to set, or with `None` to remove.
    pub settings: &'a [(String, Option<String>)],
}

fn write_project(conn: &rusqlite::Connection, project: &Project) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO projects (id, name, root, orchestrator_agent, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            root = excluded.root,
            orchestrator_agent = excluded.orchestrator_agent,
            created_at = excluded.created_at",
        params![
            project.id.to_string(),
            project.name,
            path_str(&project.root),
            project.orchestrator_agent,
            ts(&project.created_at),
        ],
    )?;
    Ok(())
}

fn write_workspace(conn: &rusqlite::Connection, w: &Workspace) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO workspaces (id, name, orchestrator_agent, created_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            orchestrator_agent = excluded.orchestrator_agent",
        params![
            w.id.to_string(),
            w.name,
            w.orchestrator_agent,
            ts(&w.created_at)
        ],
    )?;
    conn.execute(
        "DELETE FROM workspace_projects WHERE workspace_id = ?1",
        params![w.id.to_string()],
    )?;
    for (ix, p) in w.projects.iter().enumerate() {
        conn.execute(
            "INSERT INTO workspace_projects (workspace_id, project_id, position)
             VALUES (?1, ?2, ?3)",
            params![w.id.to_string(), p.to_string(), ix as i64],
        )?;
    }
    Ok(())
}

fn write_settings(
    conn: &rusqlite::Connection,
    values: &[(String, Option<String>)],
) -> StoreResult<()> {
    for (key, value) in values {
        match value {
            Some(v) => conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            )?,
            None => conn.execute("DELETE FROM settings WHERE key = ?1", params![key])?,
        };
    }
    Ok(())
}

fn project_from_row(r: &Row<'_>) -> rusqlite::Result<Project> {
    let id: String = r.get(0)?;
    let root: String = r.get(2)?;
    let created: String = r.get(4)?;
    Ok(Project {
        id: parse_id(0, &id)?,
        name: r.get(1)?,
        root: PathBuf::from(root),
        orchestrator_agent: r.get(3)?,
        created_at: parse_ts(4, &created)?,
    })
}

fn task_from_row(r: &Row<'_>) -> rusqlite::Result<Task> {
    let id: String = r.get(0)?;
    let project_id: String = r.get(1)?;
    let mode: String = r.get(5)?;
    let state: String = r.get(6)?;
    let worktree: Option<String> = r.get(8)?;
    let deps: String = r.get(10)?;
    let created: String = r.get(14)?;
    let updated: String = r.get(15)?;
    Ok(Task {
        id: parse_id(0, &id)?,
        project_id: parse_id(1, &project_id)?,
        title: r.get(2)?,
        description: r.get(3)?,
        agent: r.get(4)?,
        mode: enum_from_string::<AgentMode>(5, mode)?,
        state: enum_from_string::<TaskState>(6, state)?,
        branch: r.get(7)?,
        worktree: worktree.map(PathBuf::from),
        session_id: r.get(9)?,
        depends_on: serde_json::from_str(&deps).map_err(|e| conv_err(10, e))?,
        result: r.get(11)?,
        error: r.get(12)?,
        cost_usd: r.get(13)?,
        created_at: parse_ts(14, &created)?,
        updated_at: parse_ts(15, &updated)?,
        merged_commit: r.get(16)?,
        tokens: r.get::<_, Option<i64>>(17)?.map(|n| n as u64),
        model: r.get(18)?,
        number: r.get::<_, i64>(19)? as u32,
        difficulty: r
            .get::<_, Option<String>>(20)?
            .and_then(|d| Difficulty::parse(&d)),
        workspace_id: r
            .get::<_, Option<String>>(21)?
            .map(|id| parse_id(21, &id))
            .transpose()?,
        note: r
            .get::<_, Option<String>>(22)?
            .map(|n| serde_json::from_str(&n).map_err(|e| conv_err(22, e)))
            .transpose()?,
        base: r.get(23)?,
        merged_from: r.get(24)?,
        held: r.get(25)?,
    })
}

fn event_from_row(r: &Row<'_>) -> rusqlite::Result<AgentEvent> {
    let task_id: String = r.get(0)?;
    let seq: i64 = r.get(1)?;
    let at: String = r.get(2)?;
    let kind: String = r.get(3)?;
    Ok(AgentEvent {
        task_id: parse_id(0, &task_id)?,
        seq: u64::try_from(seq).map_err(|e| conv_err(1, e))?,
        at: parse_ts(2, &at)?,
        kind: serde_json::from_str::<AgentEventKind>(&kind).map_err(|e| conv_err(3, e))?,
    })
}

fn seq_to_i64(seq: u64) -> StoreResult<i64> {
    i64::try_from(seq).map_err(|_| StoreError::Invalid(format!("seq out of range: {seq}")))
}

impl Store {
    /// Open (creating if needed) and run migrations. Enables WAL and foreign keys.
    pub fn open(path: &Path) -> StoreResult<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let conn = rusqlite::Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let mut store = Self::init(conn)?;
        store.path = Some(std::path::absolute(path)?);
        Ok(store)
    }

    /// The folder next to the database for the files Halyard keeps of tasks; `None` for a
    /// database in memory.
    pub fn kept_dir(&self) -> Option<PathBuf> {
        Some(self.path.as_ref()?.with_file_name("kept"))
    }

    pub fn open_in_memory() -> StoreResult<Self> {
        Self::init(rusqlite::Connection::open_in_memory()?)
    }

    fn init(mut conn: rusqlite::Connection) -> StoreResult<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        Self::migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: None,
        })
    }

    fn migrate(conn: &mut rusqlite::Connection) -> StoreResult<()> {
        let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let current = usize::try_from(current).unwrap_or(0);
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", i + 1)?;
            tx.commit()?;
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, rusqlite::Connection> {
        self.conn.lock().expect("store mutex poisoned")
    }

    /// A global setting (`None` when never set).
    pub fn setting(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Set a global setting; `None` removes it.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> StoreResult<()> {
        let conn = self.lock();
        match value {
            Some(v) => conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            )?,
            None => conn.execute("DELETE FROM settings WHERE key = ?1", params![key])?,
        };
        Ok(())
    }

    /// Set (or with `None` remove) several settings at once: all of them or none.
    pub fn set_settings(&self, values: &[(String, Option<String>)]) -> StoreResult<()> {
        self.apply(&Change {
            settings: values,
            ..Change::default()
        })
    }

    /// Write everything in `change`, or nothing when any part of it fails.
    pub fn apply(&self, change: &Change<'_>) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        for project in change.projects {
            write_project(&tx, project)?;
        }
        if let Some(w) = change.workspace {
            write_workspace(&tx, w)?;
        }
        for id in change.deleted {
            tx.execute(
                "DELETE FROM workspaces WHERE id = ?1",
                params![id.to_string()],
            )?;
        }
        for id in change.deleted_projects {
            tx.execute(
                "DELETE FROM projects WHERE id = ?1",
                params![id.to_string()],
            )?;
        }
        write_settings(&tx, change.settings)?;
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_project(&self, project: &Project) -> StoreResult<()> {
        write_project(&self.lock(), project)
    }

    pub fn get_project(&self, id: ProjectId) -> StoreResult<Option<Project>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT id, name, root, orchestrator_agent, created_at FROM projects WHERE id = ?1",
                params![id.to_string()],
                project_from_row,
            )
            .optional()?)
    }

    /// Ordered by created_at ascending.
    pub fn list_projects(&self) -> StoreResult<Vec<Project>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, root, orchestrator_agent, created_at FROM projects
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map([], project_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Also deletes its tasks and their events.
    pub fn delete_project(&self, id: ProjectId) -> StoreResult<()> {
        self.lock().execute(
            "DELETE FROM projects WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(())
    }

    /// Create a workspace or replace it, with its projects in the given order.
    pub fn upsert_workspace(&self, w: &Workspace) -> StoreResult<()> {
        self.apply(&Change {
            workspace: Some(w),
            ..Change::default()
        })
    }

    /// Ordered by created_at ascending.
    pub fn list_workspaces(&self) -> StoreResult<Vec<Workspace>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, orchestrator_agent, created_at FROM workspaces
             ORDER BY created_at ASC, id ASC",
        )?;
        let mut list = stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let created: String = r.get(3)?;
                Ok(Workspace {
                    id: parse_id(0, &id)?,
                    name: r.get(1)?,
                    projects: Vec::new(),
                    orchestrator_agent: r.get(2)?,
                    created_at: parse_ts(3, &created)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = conn.prepare(
            "SELECT project_id FROM workspace_projects WHERE workspace_id = ?1
             ORDER BY position ASC",
        )?;
        for w in &mut list {
            w.projects = stmt
                .query_map(params![w.id.to_string()], |r| {
                    let id: String = r.get(0)?;
                    parse_id(0, &id)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
        }
        Ok(list)
    }

    /// Its projects and their tasks stay.
    pub fn delete_workspace(&self, id: WorkspaceId) -> StoreResult<()> {
        self.lock().execute(
            "DELETE FROM workspaces WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(())
    }

    /// Inserts a task, giving it the project's next number (`task.number` is ignored).
    /// Returns that number.
    pub fn insert_task(&self, task: &Task) -> StoreResult<u32> {
        let sql = format!(
            "INSERT INTO tasks ({TASK_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
             ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, \
             (SELECT COALESCE(MAX(number), 0) + 1 FROM tasks WHERE project_id = ?2), ?20, ?21, ?22, ?23, \
             ?24, ?25)"
        );
        let mode = enum_to_string(&task.mode)?;
        let state = enum_to_string(&task.state)?;
        let deps = serde_json::to_string(&task.depends_on)?;
        let note = task.note.as_ref().map(serde_json::to_string).transpose()?;
        let conn = self.lock();
        conn.execute(
            &sql,
            params![
                task.id.to_string(),
                task.project_id.to_string(),
                task.title,
                task.description,
                task.agent,
                mode,
                state,
                task.branch,
                task.worktree.as_deref().map(path_str),
                task.session_id,
                deps,
                task.result,
                task.error,
                task.cost_usd,
                ts(&task.created_at),
                ts(&task.updated_at),
                task.merged_commit,
                task.tokens.map(|n| n as i64),
                task.model,
                task.difficulty.map(Difficulty::as_str),
                task.workspace_id.map(|w| w.to_string()),
                note,
                task.base,
                task.merged_from,
                task.held,
            ],
        )?;
        let number: i64 = conn.query_row(
            "SELECT number FROM tasks WHERE id = ?1",
            params![task.id.to_string()],
            |r| r.get(0),
        )?;
        Ok(number as u32)
    }

    /// Replaces every column of an existing task; NotFound if absent.
    pub fn update_task(&self, task: &Task) -> StoreResult<()> {
        let mode = enum_to_string(&task.mode)?;
        let state = enum_to_string(&task.state)?;
        let deps = serde_json::to_string(&task.depends_on)?;
        let note = task.note.as_ref().map(serde_json::to_string).transpose()?;
        let n = self.lock().execute(
            "UPDATE tasks SET project_id = ?2, title = ?3, description = ?4, agent = ?5,
                mode = ?6, state = ?7, branch = ?8, worktree = ?9, session_id = ?10,
                depends_on = ?11, result = ?12, error = ?13, cost_usd = ?14,
                created_at = ?15, updated_at = ?16, merged_commit = ?17, tokens = ?18, model = ?19,
                difficulty = ?20, workspace_id = ?21, note = ?22, base = ?23,
                merged_from = ?24, held = ?25
             WHERE id = ?1",
            params![
                task.id.to_string(),
                task.project_id.to_string(),
                task.title,
                task.description,
                task.agent,
                mode,
                state,
                task.branch,
                task.worktree.as_deref().map(path_str),
                task.session_id,
                deps,
                task.result,
                task.error,
                task.cost_usd,
                ts(&task.created_at),
                ts(&task.updated_at),
                task.merged_commit,
                task.tokens.map(|n| n as i64),
                task.model,
                task.difficulty.map(Difficulty::as_str),
                task.workspace_id.map(|w| w.to_string()),
                note,
                task.base,
                task.merged_from,
                task.held,
            ],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(task.id.to_string()));
        }
        Ok(())
    }

    pub fn get_task(&self, id: TaskId) -> StoreResult<Option<Task>> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1");
        Ok(self
            .lock()
            .query_row(&sql, params![id.to_string()], task_from_row)
            .optional()?)
    }

    /// Delete a task that is still a note; false when there is none (any more).
    pub fn delete_note(&self, id: TaskId) -> StoreResult<bool> {
        let n = self.lock().execute(
            "DELETE FROM tasks WHERE id = ?1 AND state = 'note'",
            params![id.to_string()],
        )?;
        Ok(n > 0)
    }

    /// Ordered by created_at ascending.
    pub fn list_tasks(&self, project: ProjectId) -> StoreResult<Vec<Task>> {
        let sql = format!(
            "SELECT {TASK_COLUMNS} FROM tasks WHERE project_id = ?1 ORDER BY created_at ASC, id ASC"
        );
        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![project.to_string()], task_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Record a task's run; replaces the last one's.
    pub fn set_run(&self, task: TaskId, run: &Run) -> StoreResult<()> {
        self.lock().execute(
            "INSERT INTO runs (task_id, owner, pid, started) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(task_id) DO UPDATE SET
                owner = excluded.owner, pid = excluded.pid, started = excluded.started",
            params![
                task.to_string(),
                run.owner,
                run.agent.as_ref().map(|a| a.0),
                run.agent.as_ref().map(|a| &a.1),
            ],
        )?;
        Ok(())
    }

    /// A task's latest run. It stays recorded after its end: whether it goes on is up to the
    /// task's state.
    pub fn run(&self, task: TaskId) -> StoreResult<Option<Run>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT owner, pid, started FROM runs WHERE task_id = ?1",
                params![task.to_string()],
                |r| {
                    let pid: Option<u32> = r.get(1)?;
                    Ok(Run {
                        owner: r.get(0)?,
                        agent: pid.zip(r.get(2)?),
                    })
                },
            )
            .optional()?)
    }

    pub fn append_event(&self, event: &AgentEvent) -> StoreResult<()> {
        let kind = serde_json::to_string(&event.kind)?;
        self.lock().execute(
            "INSERT INTO events (task_id, seq, at, kind) VALUES (?1, ?2, ?3, ?4)",
            params![
                event.task_id.to_string(),
                seq_to_i64(event.seq)?,
                ts(&event.at),
                kind
            ],
        )?;
        Ok(())
    }

    /// Events with seq > after_seq (all if None), ordered by seq.
    pub fn list_events(
        &self,
        task: TaskId,
        after_seq: Option<u64>,
    ) -> StoreResult<Vec<AgentEvent>> {
        let after = match after_seq {
            Some(n) => seq_to_i64(n)?,
            None => -1,
        };
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT task_id, seq, at, kind FROM events
             WHERE task_id = ?1 AND seq > ?2 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![task.to_string(), after], event_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// When the task's latest event was recorded.
    pub fn last_event_at(&self, task: TaskId) -> StoreResult<Option<DateTime<Utc>>> {
        let at = self
            .lock()
            .query_row(
                "SELECT at FROM events WHERE task_id = ?1 ORDER BY seq DESC LIMIT 1",
                params![task.to_string()],
                |r| parse_ts(0, &r.get::<_, String>(0)?),
            )
            .optional()?;
        Ok(at)
    }

    pub fn last_seq(&self, task: TaskId) -> StoreResult<Option<u64>> {
        let max: Option<i64> = self.lock().query_row(
            "SELECT MAX(seq) FROM events WHERE task_id = ?1",
            params![task.to_string()],
            |r| r.get(0),
        )?;
        Ok(max.and_then(|n| u64::try_from(n).ok()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A database from before tasks could be held: nothing in it is.
    #[test]
    fn tasks_from_before_holding_are_not_held() {
        const BEFORE: usize = 12;
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..BEFORE] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", BEFORE).unwrap();
        let (project, task) = (ProjectId::new(), TaskId::new());
        conn.execute_batch(&format!(
            "INSERT INTO projects VALUES ('{project}', 'demo', '/tmp/demo', 'claude',
                '2026-01-01T00:00:00Z');
             INSERT INTO tasks (id, project_id, title, description, agent, mode, state,
                depends_on, created_at, updated_at, number)
             VALUES ('{task}', '{project}', 't', 'd', 'a', 'headless', 'backlog', '[]',
                '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 1);"
        ))
        .unwrap();
        let store = Store::init(conn).unwrap();
        let tasks = store.list_tasks(project).unwrap();
        assert_eq!(tasks.len(), 1);
        assert!(!tasks[0].held);
    }
}
