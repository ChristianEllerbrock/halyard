//! Tasks linked across repositories by their dependencies (an endpoint and its form).

use orch_core::model::{Task, TaskId, TaskState};
use std::collections::{HashMap, HashSet};

/// For every task linked to one in another repository: how many tasks of its group are
/// merged, of how many. Groups that are all merged are left out, and so are cancelled tasks.
pub fn merge_progress<'a>(
    tasks: impl IntoIterator<Item = &'a Task>,
) -> HashMap<TaskId, (usize, usize)> {
    let tasks: HashMap<TaskId, &Task> = tasks
        .into_iter()
        .filter(|t| t.state != TaskState::Cancelled)
        .map(|t| (t.id, t))
        .collect();
    let mut next: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
    for t in tasks.values() {
        for d in t.depends_on.iter().filter(|d| tasks.contains_key(d)) {
            next.entry(t.id).or_default().push(*d);
            next.entry(*d).or_default().push(t.id);
        }
    }
    let mut seen = HashSet::new();
    let mut progress = HashMap::new();
    for start in next.keys() {
        if !seen.insert(*start) {
            continue;
        }
        let mut group = vec![*start];
        let mut ix = 0;
        while ix < group.len() {
            for n in &next[&group[ix]] {
                if seen.insert(*n) {
                    group.push(*n);
                }
            }
            ix += 1;
        }
        let repos: HashSet<_> = group.iter().map(|t| tasks[t].project_id).collect();
        let merged = group
            .iter()
            .filter(|t| tasks[t].state == TaskState::Done)
            .count();
        if repos.len() > 1 && merged < group.len() {
            let total = group.len();
            progress.extend(group.into_iter().map(|t| (t, (merged, total))));
        }
    }
    progress
}

#[cfg(test)]
mod tests {
    use super::*;
    use orch_core::model::{AgentMode, ProjectId};

    fn task(project: ProjectId, state: TaskState, deps: &[&Task]) -> Task {
        let now = chrono::Utc::now();
        Task {
            id: TaskId::new(),
            project_id: project,
            number: 1,
            title: String::new(),
            description: String::new(),
            agent: String::new(),
            mode: AgentMode::Headless,
            state,
            branch: None,
            worktree: None,
            session_id: None,
            depends_on: deps.iter().map(|t| t.id).collect(),
            result: None,
            error: None,
            cost_usd: None,
            tokens: None,
            merged_commit: None,
            merged_from: None,
            held: false,
            base: None,
            model: None,
            difficulty: None,
            workspace_id: None,
            note: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn counts_merges_of_groups_that_span_repositories() {
        let (api, web) = (ProjectId::new(), ProjectId::new());
        let endpoint = task(api, TaskState::Done, &[]);
        let form = task(web, TaskState::Review, &[&endpoint]);
        let dropped = task(web, TaskState::Cancelled, &[&endpoint]);
        // Linked inside one repository only, or not at all.
        let a = task(api, TaskState::Done, &[]);
        let b = task(api, TaskState::Backlog, &[&a]);
        let alone = task(web, TaskState::Running, &[]);
        let p = merge_progress([&endpoint, &form, &dropped, &a, &b, &alone]);
        assert_eq!(p.len(), 2);
        assert_eq!(p[&endpoint.id], (1, 2));
        assert_eq!(p[&form.id], (1, 2));
        // Nothing left to say once all are merged.
        let form = task(web, TaskState::Done, &[&endpoint]);
        assert!(merge_progress([&endpoint, &form]).is_empty());
    }
}
