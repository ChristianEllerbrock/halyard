//! What the user calls a project has one repository or several. With several it is a
//! [`Workspace`] inside, and the settings of its repositories' own projects have no effect.
//! Here: whose settings count, and how a project gains and loses repositories.

use crate::credentials::SETS;
use crate::{
    AUTO_MERGE, FAST_FORWARD, HANDOFF, HANDOFF_AT, PREFERRED_WORKER, RESEARCH, Runtime, WORKERS,
    WRAP_UP, takeover::TAKEN_OVER,
};
use anyhow::{Result, anyhow, bail};
use orch_core::bus::BusEvent;
use orch_core::model::{Project, ProjectId, Scope, Task, Workspace, WorkspaceId};
use orch_core::store::Change;
use std::path::Path;

/// The settings that go along when a repository joins or leaves (credential sets: names only,
/// values are handled apart).
const COPIED: [&str; 9] = [
    WORKERS,
    PREFERRED_WORKER,
    AUTO_MERGE,
    RESEARCH,
    FAST_FORWARD,
    HANDOFF,
    HANDOFF_AT,
    WRAP_UP,
    SETS,
];

/// What a repository is called: the name of its folder.
pub fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into())
}

impl Runtime {
    /// The workspaces that hold `project`, oldest first. More than one only in old data.
    fn workspaces_holding(&self, project: ProjectId) -> Vec<Workspace> {
        let mut list = self.workspaces();
        list.retain(|w| w.projects.contains(&project));
        list
    }

    /// The scope whose settings a task follows: the workspace it was made in if that still
    /// holds its project, else one that does; only without one the project itself.
    pub fn settings_scope(&self, task: &Task) -> Scope {
        self.scope_for(task.project_id, task.workspace_id)
    }

    /// [`Runtime::settings_scope`] of a task of `project` made in `workspace`.
    pub(crate) fn scope_for(&self, project: ProjectId, workspace: Option<WorkspaceId>) -> Scope {
        self.scopes_for(project, workspace)[0]
    }

    /// The scopes that may decide for a task of `project` made in `workspace`, never empty.
    /// Several when the project is in several workspaces and `workspace` is none of them.
    fn scopes_for(&self, project: ProjectId, workspace: Option<WorkspaceId>) -> Vec<Scope> {
        let holding = self.workspaces_holding(project);
        if let Some(w) = holding.iter().find(|w| Some(w.id) == workspace) {
            return vec![w.id.into()];
        }
        if holding.is_empty() {
            return vec![project.into()];
        }
        holding.into_iter().map(|w| w.id.into()).collect()
    }

    /// Whether the orchestrator may merge the task without asking: as its scope says; where
    /// several could decide, only if all of them allow it.
    pub fn merges_unasked(&self, task: &Task) -> bool {
        self.scopes_for(task.project_id, task.workspace_id)
            .into_iter()
            .all(|s| self.auto_merge(s))
    }

    /// Whether `scope` has a say in whether the task merges unasked.
    pub fn decides_merge(&self, scope: Scope, task: &Task) -> bool {
        self.scopes_for(task.project_id, task.workspace_id)
            .contains(&scope)
    }

    /// `scope`, or for a repository that is part of a project with several, that project.
    pub fn home_scope(&self, scope: impl Into<Scope>) -> Scope {
        match scope.into() {
            Scope::Project(p) => self.scope_for(p, None),
            w => w,
        }
    }

    /// Whether something was set for the scope (kind of work, credentials, handoff, …).
    /// Auto-merge does not count: a new project has it on without anyone setting it.
    pub fn has_settings(&self, scope: impl Into<Scope>) -> bool {
        let scope = scope.into();
        COPIED
            .iter()
            .filter(|name| **name != AUTO_MERGE)
            .any(|name| self.setting(&scope.key(name)).is_some())
    }

    /// Change the name of a project with one repository.
    pub fn rename_project(&self, id: ProjectId, name: &str) -> Result<Project> {
        let name = name.trim();
        if name.is_empty() {
            bail!("the project needs a name");
        }
        let project = Project {
            name: name.to_string(),
            ..self.project(id)?
        };
        self.store.upsert_project(&project)?;
        self.bus.publish(BusEvent::ProjectChanged(project.clone()));
        Ok(project)
    }

    /// Refuses a repository that is part of another project with several.
    fn check_free(&self, project: &Project, joining: WorkspaceId) -> Result<()> {
        if let Some(other) = self
            .workspaces_holding(project.id)
            .iter()
            .find(|w| w.id != joining)
        {
            bail!(
                "{} already belongs to the project {}",
                folder_name(&project.root),
                other.name
            );
        }
        Ok(())
    }

    /// In a project with several repositories each is called by its folder's name; a name
    /// the user gave it before was the project's. `None`: it is called that already.
    fn renamed_to_folder(&self, project: Project) -> Option<Project> {
        let name = folder_name(&project.root);
        if project.name == name || project.root.file_name().is_none() {
            return None;
        }
        Some(Project { name, ..project })
    }

    /// The settings a repository starts with when it leaves `from`: a copy of its settings,
    /// but never merging unasked.
    fn settings_on_leaving(&self, from: &Workspace, project: ProjectId) -> SettingsWrites {
        let (from, to) = (Scope::from(from.id), Scope::from(project));
        COPIED
            .iter()
            .map(|name| {
                let value = (*name != AUTO_MERGE)
                    .then(|| self.setting(&from.key(name)))
                    .flatten();
                (to.key(name), value)
            })
            .collect()
    }

    /// The writes for the repositories that leave `w` and are then in no project with
    /// several: their settings and orchestrator agent.
    fn leaving(
        &self,
        w: &Workspace,
        gone: &[ProjectId],
    ) -> Result<(Vec<Project>, SettingsWrites, Vec<ProjectId>)> {
        let (mut projects, mut settings, mut left) = (Vec::new(), Vec::new(), Vec::new());
        for &id in gone {
            // Removed from Halyard altogether, or still part of another one.
            let Some(project) = self.store.get_project(id)? else {
                continue;
            };
            if self.workspaces_holding(id).iter().any(|o| o.id != w.id) {
                continue;
            }
            settings.extend(self.settings_on_leaving(w, id));
            projects.push(Project {
                orchestrator_agent: w.orchestrator_agent.clone(),
                ..project
            });
            left.push(id);
        }
        Ok((projects, settings, left))
    }

    /// Create a workspace or change its name, repositories or orchestrator agent. A
    /// repository that leaves it gets a copy of its settings with auto-merge off.
    pub fn save_workspace(&self, w: Workspace) -> Result<Workspace> {
        let old = self.workspace(w.id);
        let before: &[ProjectId] = old.as_ref().map_or(&[], |o| &o.projects);
        let mut ids = Vec::new();
        let mut changed = Vec::new();
        for p in &w.projects {
            let project = self.project(*p)?;
            if ids.contains(p) {
                continue;
            }
            ids.push(*p);
            if !before.contains(p) {
                self.check_free(&project, w.id)?;
                changed.extend(self.renamed_to_folder(project));
            }
        }
        let name = w.name.trim().to_string();
        if name.is_empty() {
            bail!("the project needs a name");
        }
        if ids.is_empty() {
            bail!("a project needs at least one repository");
        }
        let gone: Vec<ProjectId> = before
            .iter()
            .filter(|p| !ids.contains(p))
            .copied()
            .collect();
        let w = Workspace {
            name,
            projects: ids,
            ..w
        };
        let (leaving, settings, left) = match &old {
            Some(old) => self.leaving(
                &Workspace {
                    orchestrator_agent: w.orchestrator_agent.clone(),
                    ..old.clone()
                },
                &gone,
            )?,
            None => Default::default(),
        };
        changed.extend(leaving);
        self.store.apply(&Change {
            projects: &changed,
            workspace: Some(&w),
            settings: &settings,
            ..Change::default()
        })?;
        for p in left {
            self.drop_values(p.into(), None);
        }
        if old.is_none() {
            self.take_over_settings_of(&w);
        }
        self.publish_projects(changed);
        self.bus.publish(BusEvent::WorkspaceChanged(w.clone()));
        // Its credentials are for the projects it has now.
        self.credentials_changed();
        Ok(w)
    }

    fn publish_projects(&self, changed: Vec<Project>) {
        for p in changed {
            self.bus.publish(BusEvent::ProjectChanged(p));
        }
    }

    /// A project with one repository gains others: it becomes a workspace with the same name,
    /// orchestrator and exactly its settings; the added repositories' settings have no say.
    /// Written all at once or not at all.
    pub fn grow_project(&self, base: ProjectId, added: &[ProjectId]) -> Result<Workspace> {
        let first = self.project(base)?;
        let id = WorkspaceId::new();
        let mut ids = vec![base];
        for p in added {
            if !ids.contains(p) {
                ids.push(*p);
            }
        }
        if ids.len() < 2 {
            bail!("pick at least one repository to add");
        }
        let mut changed = Vec::new();
        for p in &ids {
            let project = self.project(*p)?;
            self.check_free(&project, id)?;
            changed.extend(self.renamed_to_folder(project));
        }
        let w = Workspace {
            id,
            name: first.name.clone(),
            projects: ids,
            orchestrator_agent: first.orchestrator_agent.clone(),
            created_at: chrono::Utc::now(),
        };
        let (from, to) = (Scope::from(base), Scope::from(w.id));
        let mut settings: SettingsWrites = COPIED
            .iter()
            .map(|name| (to.key(name), self.setting(&from.key(name))))
            .collect();
        // The takeover at start must not merge the repositories' settings into these.
        settings.push((to.key(TAKEN_OVER), Some("true".into())));
        self.store
            .apply(&Change {
                projects: &changed,
                workspace: Some(&w),
                settings: &settings,
                ..Change::default()
            })
            .map_err(|e| anyhow!("the repositories were not added: {e}"))?;
        self.move_values(from, to);
        self.publish_projects(changed);
        self.bus.publish(BusEvent::WorkspaceChanged(w.clone()));
        self.credentials_changed();
        Ok(w)
    }

    /// Delete a workspace and its settings: its repositories become projects of their own,
    /// each with a copy of the settings and auto-merge off. Tasks and files stay.
    pub fn remove_workspace(&self, id: WorkspaceId) -> Result<()> {
        let (projects, mut settings, left) = match self.workspace(id) {
            Some(w) => self.leaving(&w, &w.projects)?,
            None => Default::default(),
        };
        let scope = Scope::from(id);
        for name in COPIED.iter().chain([&TAKEN_OVER]) {
            settings.push((scope.key(name), None));
        }
        self.store.apply(&Change {
            projects: &projects,
            deleted: Some(id),
            settings: &settings,
            ..Change::default()
        })?;
        for p in left {
            self.drop_values(p.into(), None);
        }
        self.drop_values(scope, None);
        self.publish_projects(projects);
        self.bus.publish(BusEvent::WorkspaceRemoved(id));
        self.credentials_changed();
        Ok(())
    }
}

/// Settings to write, see [`Change::settings`].
type SettingsWrites = Vec<(String, Option<String>)>;
