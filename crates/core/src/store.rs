//! SQLite persistence. Synchronous (rusqlite) behind a mutex; calls are short.

use crate::model::{AgentEvent, Project, ProjectId, Task, TaskId};
use std::path::Path;
use std::sync::Mutex;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not found: {0}")]
    NotFound(String),
}

pub type StoreResult<T> = Result<T, StoreError>;

pub struct Store {
    conn: Mutex<rusqlite::Connection>,
}

impl Store {
    /// Open (creating if needed) and run migrations. Enables WAL and foreign keys.
    pub fn open(path: &Path) -> StoreResult<Self> { todo!() }
    pub fn open_in_memory() -> StoreResult<Self> { todo!() }

    pub fn upsert_project(&self, project: &Project) -> StoreResult<()> { todo!() }
    pub fn get_project(&self, id: ProjectId) -> StoreResult<Option<Project>> { todo!() }
    /// Ordered by created_at ascending.
    pub fn list_projects(&self) -> StoreResult<Vec<Project>> { todo!() }
    /// Also deletes its tasks and their events.
    pub fn delete_project(&self, id: ProjectId) -> StoreResult<()> { todo!() }

    pub fn insert_task(&self, task: &Task) -> StoreResult<()> { todo!() }
    /// Replaces every column of an existing task; NotFound if absent.
    pub fn update_task(&self, task: &Task) -> StoreResult<()> { todo!() }
    pub fn get_task(&self, id: TaskId) -> StoreResult<Option<Task>> { todo!() }
    /// Ordered by created_at ascending.
    pub fn list_tasks(&self, project: ProjectId) -> StoreResult<Vec<Task>> { todo!() }

    pub fn append_event(&self, event: &AgentEvent) -> StoreResult<()> { todo!() }
    /// Events with seq > after_seq (all if None), ordered by seq.
    pub fn list_events(&self, task: TaskId, after_seq: Option<u64>) -> StoreResult<Vec<AgentEvent>> { todo!() }
    pub fn last_seq(&self, task: TaskId) -> StoreResult<Option<u64>> { todo!() }
}
