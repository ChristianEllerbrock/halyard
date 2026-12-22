//! Token and cost totals of a project's tasks, for the Stats tab.

use orch_core::model::{Task, TaskId, TaskState};

/// Totals of a group of tasks (one agent, one model, or all).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub label: String,
    pub tasks: usize,
    /// In review or done.
    pub finished: usize,
    pub failed: usize,
    pub tokens: u64,
    pub cost: f64,
    /// Tasks that reported a cost (only some CLIs do).
    pub priced: usize,
}

impl Row {
    fn add(&mut self, t: &Task) {
        self.tasks += 1;
        match t.state {
            TaskState::Review | TaskState::Done => self.finished += 1,
            TaskState::Failed => self.failed += 1,
            _ => {}
        }
        self.tokens += t.tokens.unwrap_or(0);
        if let Some(c) = t.cost_usd {
            self.cost += c;
            self.priced += 1;
        }
    }
}

/// One task among the costliest.
#[derive(Debug, Clone, PartialEq)]
pub struct TopTask {
    pub id: TaskId,
    pub title: String,
    pub agent: String,
    pub tokens: u64,
    pub cost: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub total: Row,
    /// Per agent, most tokens first.
    pub by_agent: Vec<Row>,
    /// Per agent and model ("claude · opus", "grok · default"), most tokens first.
    pub by_model: Vec<Row>,
    /// Up to `TOP` tasks with the most tokens.
    pub top: Vec<TopTask>,
}

pub const TOP: usize = 10;

/// `model_of` names the model of a task that was given one.
pub fn compute<'a>(
    tasks: impl IntoIterator<Item = &'a Task>,
    model_of: impl Fn(&Task) -> Option<String>,
) -> Stats {
    let mut s = Stats {
        total: Row {
            label: "All agents".into(),
            ..Row::default()
        },
        ..Stats::default()
    };
    let mut top = Vec::new();
    // Notes are not tasks yet: no agent, no cost.
    for t in tasks.into_iter().filter(|t| t.state != TaskState::Note) {
        s.total.add(t);
        group(&mut s.by_agent, &t.agent).add(t);
        let model = t.model.as_ref().and_then(|_| model_of(t));
        let model = format!(
            "{} \u{b7} {}",
            t.agent,
            model.as_deref().unwrap_or("default")
        );
        group(&mut s.by_model, &model).add(t);
        if t.tokens.is_some() || t.cost_usd.is_some() {
            top.push(TopTask {
                id: t.id,
                title: t.title.clone(),
                agent: t.agent.clone(),
                tokens: t.tokens.unwrap_or(0),
                cost: t.cost_usd,
            });
        }
    }
    let order = |a: &Row, b: &Row| b.tokens.cmp(&a.tokens).then_with(|| a.label.cmp(&b.label));
    s.by_agent.sort_by(order);
    s.by_model.sort_by(order);
    top.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.title.cmp(&b.title)));
    top.truncate(TOP);
    s.top = top;
    s
}

fn group<'r>(rows: &'r mut Vec<Row>, label: &str) -> &'r mut Row {
    match rows.iter().position(|r| r.label == label) {
        Some(i) => &mut rows[i],
        None => {
            rows.push(Row {
                label: label.to_string(),
                ..Row::default()
            });
            rows.last_mut().unwrap()
        }
    }
}

/// "$1.23", or "—" when no task of the row reported a cost.
pub fn cost_text(row: &Row) -> String {
    if row.priced == 0 {
        "\u{2014}".into()
    } else {
        format!("${:.2}", row.cost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(
        title: &str,
        agent: &str,
        model: Option<&str>,
        state: TaskState,
        tokens: Option<u64>,
        cost: Option<f64>,
    ) -> Task {
        let now = chrono::Utc::now();
        Task {
            id: TaskId::new(),
            project_id: orch_core::model::ProjectId::new(),
            number: 0,
            difficulty: None,
            workspace_id: None,
            note: None,
            title: title.into(),
            description: String::new(),
            agent: agent.into(),
            mode: Default::default(),
            state,
            branch: None,
            worktree: None,
            session_id: None,
            depends_on: vec![],
            result: None,
            error: None,
            cost_usd: cost,
            tokens,
            merged_commit: None,
            merged_from: None,
            base: None,
            model: model.map(Into::into),
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn groups_by_agent_and_model_most_tokens_first() {
        let tasks = [
            task(
                "a",
                "claude",
                Some("opus"),
                TaskState::Done,
                Some(100),
                Some(0.5),
            ),
            task(
                "b",
                "claude",
                Some("sonnet"),
                TaskState::Failed,
                Some(50),
                Some(0.25),
            ),
            task("c", "grok", None, TaskState::Review, Some(1000), None),
            task("d", "grok", None, TaskState::Running, None, None),
        ];
        let s = compute(&tasks, |t| t.model.clone());
        assert_eq!(s.total.tasks, 4);
        assert_eq!(s.total.finished, 2);
        assert_eq!(s.total.failed, 1);
        assert_eq!(s.total.tokens, 1150);
        assert_eq!(s.total.priced, 2);
        assert!((s.total.cost - 0.75).abs() < 1e-9);

        let agents: Vec<_> = s
            .by_agent
            .iter()
            .map(|r| (r.label.as_str(), r.tasks))
            .collect();
        assert_eq!(agents, [("grok", 2), ("claude", 2)]);
        let models: Vec<_> = s.by_model.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            models,
            [
                "grok \u{b7} default",
                "claude \u{b7} opus",
                "claude \u{b7} sonnet"
            ]
        );

        // The running task reported nothing, so it is not among the top tasks.
        let top: Vec<_> = s.top.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(top, ["c", "a", "b"]);
    }

    #[test]
    fn cost_is_a_dash_when_nothing_reported_one() {
        let s = compute(
            &[task("c", "grok", None, TaskState::Done, Some(10), None)],
            |t| t.model.clone(),
        );
        assert_eq!(cost_text(&s.by_agent[0]), "\u{2014}");
        let s = compute(
            &[task(
                "a",
                "claude",
                None,
                TaskState::Done,
                None,
                Some(1.234),
            )],
            |t| t.model.clone(),
        );
        assert_eq!(cost_text(&s.total), "$1.23");
    }

    #[test]
    fn keeps_only_the_top_ten() {
        let tasks: Vec<_> = (0..15u64)
            .map(|i| {
                task(
                    &format!("t{i}"),
                    "grok",
                    None,
                    TaskState::Done,
                    Some(i),
                    None,
                )
            })
            .collect();
        let s = compute(&tasks, |t| t.model.clone());
        assert_eq!(s.top.len(), TOP);
        assert_eq!(s.top[0].tokens, 14);
    }
}
