//! A workspace has settings of its own, which apply to all its repositories. So that one does
//! not change how it behaves, they are filled once from the settings its repositories have:
//! at start for the workspaces there are, and when a new one is created. The repositories'
//! settings stay as they are.

use crate::credentials::SETS;
use crate::{AUTO_MERGE, FAST_FORWARD, PREFERRED_WORKER, RESEARCH, Runtime, WORKERS};
use anyhow::Result;
use orch_core::model::{Scope, Workspace};

/// Settings name (see [`Scope::key`]) saying that a workspace has taken its settings over,
/// so that what the user changes later is never overwritten.
pub(crate) const TAKEN_OVER: &str = "settings_taken_over";

impl Runtime {
    /// Call once at start: takes over the settings of the workspaces that have not yet.
    pub fn take_over_workspace_settings(&self) {
        for w in self.workspaces() {
            self.take_over_settings_of(&w);
        }
    }

    /// Does nothing if it was done before. A failure is only logged: nothing was written
    /// then, and the next start tries again.
    pub(crate) fn take_over_settings_of(&self, w: &Workspace) {
        if let Err(e) = self.try_take_over(w) {
            tracing::warn!(workspace = %w.id, "taking over its repositories' settings failed: {e:#}");
        }
    }

    fn try_take_over(&self, w: &Workspace) -> Result<()> {
        let scope = Scope::Workspace(w.id);
        if self.store.setting(&scope.key(TAKEN_OVER))?.is_some() {
            return Ok(());
        }
        let Some((&first, others)) = w.projects.split_first() else {
            return Ok(());
        };
        let repos = &w.projects;

        // What merges without asking, or changes the instructions, only if all say so.
        let auto_merge = repos.iter().all(|p| self.auto_merge(*p));
        let research = repos.iter().all(|p| self.research(*p));
        let fast_forward = repos.iter().all(|p| self.fast_forward(*p));

        // The AIs every repository allows, else those of the first one.
        let mut workers = self.workers(first);
        workers.retain(|a| others.iter().all(|p| self.workers(*p).contains(a)));
        if workers.is_empty() {
            workers = self.workers(first);
        }
        let narrowed = repos
            .iter()
            .any(|p| self.setting(&Scope::Project(*p).key(WORKERS)).is_some());
        let preferred = self.preferred_worker(first).filter(|a| {
            workers.contains(a)
                && others
                    .iter()
                    .all(|p| self.preferred_worker(*p).as_ref() == Some(a))
        });

        let on = |on: bool| on.then(|| "true".to_string());
        self.store.set_settings(&[
            (scope.key(AUTO_MERGE), on(auto_merge)),
            (scope.key(RESEARCH), on(research)),
            (
                scope.key(FAST_FORWARD),
                (!fast_forward).then(|| "false".into()),
            ),
            (scope.key(WORKERS), narrowed.then(|| workers.join(","))),
            (scope.key(PREFERRED_WORKER), preferred),
            (scope.key(SETS), self.sets_taken_over(w)?),
            (scope.key(TAKEN_OVER), Some("true".into())),
        ])?;
        self.credentials_changed();
        Ok(())
    }
}
