//! A workspace has settings of its own, which apply to all its repositories. So that one does
//! not change how it behaves, they are filled once from the settings its repositories have:
//! at start for the workspaces there are, from their repositories' own projects, and when a
//! new one is created, from what applied to its repositories until then (in the same write).
//! The repositories' settings stay as they are.

use crate::credentials::SETS;
use crate::projects::SettingsWrites;
use crate::{
    AUTO_MERGE, FAST_FORWARD, PREFERRED_WORKER, RESEARCH, Runtime, TELL_ORCHESTRATOR, WORKERS,
};
use anyhow::Result;
use orch_core::model::{Project, Scope, Workspace};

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
    fn take_over_settings_of(&self, w: &Workspace) {
        if let Err(e) = self.try_take_over(w) {
            tracing::warn!(workspace = %w.id, "taking over its repositories' settings failed: {e:#}");
        }
    }

    fn try_take_over(&self, w: &Workspace) -> Result<()> {
        let scope = Scope::Workspace(w.id);
        if self.store.setting(&scope.key(TAKEN_OVER))?.is_some() {
            return Ok(());
        }
        let sources = w
            .projects
            .iter()
            .map(|p| Ok((self.project(*p)?, Scope::Project(*p))))
            .collect::<Result<Vec<_>>>()?;
        self.store
            .set_settings(&self.takeover_writes(w, &sources)?)?;
        self.credentials_changed();
        Ok(())
    }

    /// The settings `w` takes over from `sources`: its repositories, each with the scope
    /// whose settings are the repository's.
    pub(crate) fn takeover_writes(
        &self,
        w: &Workspace,
        sources: &[(Project, Scope)],
    ) -> Result<SettingsWrites> {
        let scope = Scope::Workspace(w.id);
        let Some(&(_, first)) = sources.first() else {
            return Ok(Vec::new());
        };
        let from = || sources.iter().map(|(_, s)| *s);

        // What merges without asking, or changes the instructions, only if all say so.
        let auto_merge = from().all(|s| self.auto_merge(s));
        let research = from().all(|s| self.research(s));
        let fast_forward = from().all(|s| self.fast_forward(s));
        let tell = from().all(|s| self.tell_orchestrator(s));

        // The AIs every repository allows, else those of the first one.
        let mut workers = self.workers(first);
        workers.retain(|a| from().all(|s| self.workers(s).contains(a)));
        if workers.is_empty() {
            workers = self.workers(first);
        }
        let narrowed = from().any(|s| self.setting(&s.key(WORKERS)).is_some());
        let preferred = self.preferred_worker(first).filter(|a| {
            workers.contains(a) && from().all(|s| self.preferred_worker(s).as_ref() == Some(a))
        });

        let on = |on: bool| on.then(|| "true".to_string());
        Ok(vec![
            (scope.key(AUTO_MERGE), on(auto_merge)),
            (scope.key(RESEARCH), on(research)),
            (
                scope.key(FAST_FORWARD),
                (!fast_forward).then(|| "false".into()),
            ),
            (
                scope.key(TELL_ORCHESTRATOR),
                (!tell).then(|| "false".into()),
            ),
            (scope.key(WORKERS), narrowed.then(|| workers.join(","))),
            (scope.key(PREFERRED_WORKER), preferred),
            (scope.key(SETS), self.sets_taken_over(w, sources)?),
            (scope.key(TAKEN_OVER), Some("true".into())),
        ])
    }
}
