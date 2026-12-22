//! What the user arranged in the interactive rebase view (`panels/rebase.rs`), without the view.

use orch_git::{NewCommit, PlannedCommit, RebaseRange, Rewrite};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Pick,
    Reword,
    /// Goes into the next commit below that stays.
    Squash,
    Drop,
}

impl Action {
    pub const ALL: [Action; 4] = [Action::Pick, Action::Reword, Action::Squash, Action::Drop];

    pub fn label(self) -> &'static str {
        match self {
            Action::Pick => "Pick",
            Action::Reword => "Reword",
            Action::Squash => "Squash",
            Action::Drop => "Drop",
        }
    }

    /// The key that chooses it: the first letter.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|a| a.label()[..1].eq_ignore_ascii_case(key))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub commit: PlannedCommit,
    pub action: Action,
    /// What was typed; counts while the action is `Reword`.
    pub message: Option<String>,
}

pub struct Plan {
    pub range: RebaseRange,
    /// Newest first, as in the Graph.
    pub rows: Vec<Row>,
}

impl Plan {
    pub fn new(range: RebaseRange) -> Self {
        let rows = range.commits.iter().map(|c| Row {
            commit: c.clone(),
            action: Action::Pick,
            message: None,
        });
        Self {
            rows: rows.collect(),
            range,
        }
    }

    /// Move a row to where another one is; those between make room.
    pub fn move_row(&mut self, from: usize, to: usize) {
        if from < self.rows.len() && to < self.rows.len() {
            let row = self.rows.remove(from);
            self.rows.insert(to, row);
        }
    }

    /// The row a squashed one goes into.
    pub fn target(&self, ix: usize) -> Option<usize> {
        (ix + 1..self.rows.len())
            .find(|i| matches!(self.rows[*i].action, Action::Pick | Action::Reword))
    }

    /// The rows squashed into this one, oldest first.
    pub fn squashed(&self, ix: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for i in (0..ix).rev() {
            match self.rows[i].action {
                Action::Squash => out.push(i),
                Action::Drop => {}
                Action::Pick | Action::Reword => break,
            }
        }
        out
    }

    /// The messages of a commit and of those squashed into it, one after another.
    pub fn joined_message(&self, ix: usize) -> String {
        let all = std::iter::once(ix).chain(self.squashed(ix));
        let all: Vec<&str> = all
            .map(|i| self.rows[i].commit.message.trim())
            .filter(|m| !m.is_empty())
            .collect();
        all.join("\n\n")
    }

    /// The commits to make, oldest first, or what is in the way.
    pub fn result(&self) -> Result<Vec<NewCommit>, String> {
        let mut new = Vec::new();
        for ix in (0..self.rows.len()).rev() {
            let row = &self.rows[ix];
            match row.action {
                Action::Drop => continue,
                Action::Squash if self.target(ix).is_none() => {
                    return Err(format!(
                        "{} has no commit below to be squashed into.",
                        row.commit.short
                    ));
                }
                Action::Squash => continue,
                Action::Pick | Action::Reword => {}
            }
            let squashed = self.squashed(ix);
            let message = match (row.action, &row.message) {
                (Action::Reword, Some(m)) => m.trim().to_string(),
                _ => self.joined_message(ix),
            };
            if row.action == Action::Reword && message.is_empty() {
                return Err(format!("{} needs a message.", row.commit.short));
            }
            let commits = std::iter::once(ix).chain(squashed);
            new.push(NewCommit {
                commits: commits.map(|i| self.rows[i].commit.id.clone()).collect(),
                message: (message != row.commit.message.trim()).then_some(message),
            });
        }
        if new.is_empty() {
            return Err("At least one commit has to stay.".into());
        }
        Ok(new)
    }

    /// Whether the user changed anything.
    pub fn touched(&self) -> bool {
        let same = |(row, c): (&Row, &PlannedCommit)| {
            row.commit.id == c.id && row.action == Action::Pick && row.message.is_none()
        };
        !self.rows.iter().zip(&self.range.commits).all(same)
    }

    /// How many commits get replaced: those before the first change stay, if they follow the base
    /// already.
    pub fn rewrite(&self, new: &[NewCommit]) -> Rewrite {
        let old: Vec<&PlannedCommit> = self.range.commits.iter().rev().collect();
        let kept = old
            .iter()
            .zip(new)
            .take_while(|(c, n)| {
                self.range.linear
                    && n.message.is_none()
                    && matches!(&n.commits[..], [id] if *id == c.id)
            })
            .count();
        Rewrite {
            commits: old.len() - kept,
            pushed: old[kept..].iter().filter(|c| c.pushed).count(),
            dirty: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// d, c, b, a from top to bottom; a and b are on the remote.
    fn plan() -> Plan {
        let commit = |id: &str| PlannedCommit {
            id: id.into(),
            short: id.into(),
            author: "Jane".into(),
            email: String::new(),
            message: format!("Message {id}"),
            pushed: id < "c",
        };
        Plan::new(RebaseRange {
            branch: "main".into(),
            head: "d".into(),
            onto: "0".into(),
            commits: ["d", "c", "b", "a"].map(commit).to_vec(),
            merges: 0,
            linear: true,
        })
    }

    fn told(plan: &Plan) -> Vec<(String, Option<String>)> {
        let new = plan.result().unwrap();
        new.into_iter()
            .map(|n| (n.commits.concat(), n.message))
            .collect()
    }

    #[test]
    fn squashes_into_the_next_commit_that_stays() {
        let mut p = plan();
        p.rows[0].action = Action::Squash;
        p.rows[1].action = Action::Drop;
        p.rows[2].action = Action::Squash;
        assert_eq!(p.target(0), Some(3));
        assert_eq!(p.squashed(3), [2, 0]);
        let all = "Message a\n\nMessage b\n\nMessage d";
        assert_eq!(told(&p), [("abd".into(), Some(all.into()))]);

        // A message of its own replaces them all.
        p.rows[3].action = Action::Reword;
        assert_eq!(told(&p)[0].1.as_deref(), Some(all));
        p.rows[3].message = Some("One\n".into());
        assert_eq!(told(&p)[0].1.as_deref(), Some("One"));
        p.rows[3].message = Some(" \n".into());
        assert_eq!(p.result().unwrap_err(), "a needs a message.");

        p.rows[3].action = Action::Squash;
        assert!(p.result().unwrap_err().contains("no commit below"));
        for r in &mut p.rows {
            r.action = Action::Drop;
        }
        assert!(p.result().unwrap_err().contains("has to stay"));
    }

    #[test]
    fn counts_the_commits_from_the_first_change_on() {
        let count = |p: &Plan| {
            let r = p.rewrite(&p.result().unwrap());
            (r.commits, r.pushed)
        };
        let mut p = plan();
        assert!(!p.touched());
        assert_eq!(count(&p), (0, 0));
        // Reword without a new text changes nothing.
        p.rows[3].action = Action::Reword;
        assert!(p.touched());
        assert_eq!(count(&p), (0, 0));

        let mut p = plan();
        p.move_row(0, 1);
        assert_eq!(p.rows[0].commit.id, "c");
        assert!(p.touched());
        assert_eq!(count(&p), (2, 0));
        p.move_row(3, 0);
        assert_eq!(p.rows[0].commit.id, "a");
        assert_eq!(count(&p), (4, 2));

        let mut p = plan();
        p.rows[0].action = Action::Drop;
        assert_eq!(count(&p), (1, 0));
        // Onto another line: all of them.
        let mut p = plan();
        p.range.linear = false;
        assert_eq!(count(&p), (4, 2));
    }

    #[test]
    fn the_first_letter_chooses() {
        assert_eq!(Action::from_key("s"), Some(Action::Squash));
        assert_eq!(Action::from_key("R"), Some(Action::Reword));
        assert_eq!(Action::from_key("x"), None);
        assert_eq!(Action::from_key("down"), None);
    }
}
