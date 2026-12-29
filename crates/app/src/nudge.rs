//! The message Halyard types to an idle orchestrator when a task settles. An orchestrator hears
//! of it by itself only while it waits in `wait_for_tasks`; if its turn has ended, the task
//! would sit in review unnoticed. [`Ledger`] knows what it has not heard of yet, [`message`]
//! decides whether to say it now; `AppModel::tell_orchestrators` does it.

use orch_core::model::{TaskId, TaskState};
use orch_mcp::prompt::{Blocked, Shown};
use orch_pty::Snapshot;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Tasks that settle this close together go into one message.
const GATHER: Duration = Duration::from_secs(2);
/// But none waits longer than this for others.
const GATHER_AT_MOST: Duration = Duration::from_secs(10);
/// A CLI that says it is idle but still prints works on, as when a hook of the user's kept it
/// from stopping (its spinner moves all the time).
const SILENT: Duration = Duration::from_millis(1500);
/// Unless it has been idle for this long: then something else on its screen moves.
const IDLE_ANYWAY: Duration = Duration::from_secs(10);
/// More tasks than this are only counted. A CLI folds up a long text as if it was pasted, and
/// then it cannot be checked on the screen before Return.
const NAMED: usize = 12;

struct Settled {
    at: Instant,
    told: bool,
}

/// The tasks that went to review or failed, until the orchestrator has heard of them.
#[derive(Default)]
pub struct Ledger(HashMap<TaskId, Settled>);

impl Ledger {
    /// A task was in the state `before` and is in `now`.
    pub fn changed(&mut self, task: TaskId, before: Option<TaskState>, now: TaskState) {
        if !matches!(now, TaskState::Review | TaskState::Failed) {
            // Merged, cancelled, or at work again: then it settles anew.
            self.0.remove(&task);
        } else if before == Some(TaskState::Running) {
            let at = Instant::now();
            self.0.insert(task, Settled { at, told: false });
        }
    }

    /// The orchestrator has heard of it in another way.
    pub fn seen(&mut self, task: TaskId) {
        if self.due(task).is_some() {
            self.0.remove(&task);
        }
    }

    pub fn told(&mut self, task: TaskId) {
        if let Some(settled) = self.0.get_mut(&task) {
            settled.told = true;
        }
    }

    pub fn retain(&mut self, keep: impl Fn(TaskId) -> bool) {
        self.0.retain(|task, _| keep(*task));
    }

    /// How long ago a task settled that the orchestrator is still to be told of.
    pub fn due(&self, task: TaskId) -> Option<Duration> {
        let settled = self.0.get(&task).filter(|s| !s.told)?;
        Some(settled.at.elapsed())
    }

    pub fn was_told(&self, task: TaskId) -> bool {
        self.0.get(&task).is_some_and(|s| s.told)
    }
}

/// A task to tell of.
#[derive(Debug, Clone)]
pub struct Due {
    /// "#12", with several repositories "backend #12".
    pub label: String,
    pub failed: bool,
    pub settled_for: Duration,
}

/// How a running orchestrator stands.
#[derive(Debug, Clone, Copy)]
pub struct Orchestrator {
    /// The project's setting.
    pub wanted: bool,
    /// How long its CLI has reported to be at an empty prompt; `None` while it works, has a
    /// dialog open or the user has typed something, and always for a CLI that cannot tell.
    pub at_prompt: Option<Duration>,
    /// It may be in a turn nonetheless, for a prompt that was queued during the last one.
    pub may_go_on: bool,
    /// Whether its screen shows the empty prompt, too.
    pub on_screen: bool,
    pub in_tool_call: bool,
    /// How long it has printed nothing.
    pub silent: Duration,
}

impl Orchestrator {
    /// Whether it gets a message about a settled task, now or in a moment.
    pub fn can_be_told(&self) -> bool {
        self.wanted && self.at_prompt.is_some() && self.on_screen && !self.in_tool_call
    }
}

/// What to type now, if anything. Only numbers and our own words: a title or an error can be
/// an agent's text, which would arrive as if the user had written it.
pub fn message(due: &[Due], orchestrator: &Orchestrator) -> Option<String> {
    let idle_anyway = orchestrator.at_prompt? >= IDLE_ANYWAY && !orchestrator.may_go_on;
    let still = orchestrator.silent >= SILENT || idle_anyway;
    let last = due.iter().map(|d| d.settled_for).min()?;
    let first = due.iter().map(|d| d.settled_for).max()?;
    let gathered = last >= GATHER || first >= GATHER_AT_MOST;
    if !orchestrator.can_be_told() || !still || !gathered {
        return None;
    }
    let mut parts: Vec<String> = due
        .iter()
        .take(NAMED)
        .map(|d| {
            let how = if d.failed { "failed" } else { "is in review" };
            format!("{} {how}", one_line(&d.label))
        })
        .collect();
    if due.len() > NAMED {
        parts.push(format!("{} more are done", due.len() - NAMED));
    }
    let them = if due.len() == 1 { "it" } else { "them" };
    Some(format!(
        "[Halyard] {}. Look at {them} and carry on.",
        parts.join(", ")
    ))
}

/// Without line breaks and control characters, which a CLI would take for keys. A repository's
/// name is a folder's, which may have any character.
pub fn one_line(label: &str) -> String {
    let words = label.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<&str> = words.filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

/// At least this much of a long line has to show before it is sent.
const TAIL: usize = 20;

/// The prompt as a CLI's screen shows it. claude and copilot draw it alike, from the first
/// column on: a line, "❯" with the text, a line. Their dialogs and menus replace it; only
/// claude shows a dialog above it while text stands in it.
///
/// Of a text higher than about half the screen, both show the end only. claude then writes
/// "↑ 3 more" into the upper line and shows no "❯", and where little room is left, the lower
/// line is missing.
#[derive(Debug, PartialEq, Eq)]
pub struct PromptBox {
    /// Without any white space, as long text is wrapped. Can be a suggestion.
    text: String,
    /// The text cursor stands at the start, as in an empty prompt. Dialogs hide it.
    at_start: bool,
    /// claude says that there is more text above, or the end does not fit on the screen.
    cut_above: bool,
    cut_below: bool,
}

impl PromptBox {
    pub fn find(snap: &Snapshot) -> Option<PromptBox> {
        let row = |ix: usize| -> String { snap.rows[ix].iter().map(|s| s.text.as_str()).collect() };
        let rows: Vec<String> = (0..snap.rows.len()).map(row).collect();
        Self::find_in(&rows, snap.cursor)
    }

    fn find_in(rows: &[String], cursor: Option<(usize, usize)>) -> Option<PromptBox> {
        let line = |row: &String| row.starts_with("\u{2500}\u{2500}\u{2500}");
        let more = |row: &String| line(row) && row.contains('\u{2191}');
        let first = (1..rows.len()).rfind(|&ix| {
            let mut start = rows[ix].chars();
            more(&rows[ix - 1])
                || line(&rows[ix - 1])
                    && start.next() == Some('\u{276f}')
                    && start.next().is_none_or(char::is_whitespace)
        })?;
        let cut_above = more(&rows[first - 1]);
        let end = rows[first..].iter().position(line);
        let height = end.or(cut_above.then_some(rows.len() - first))?;
        let text = rows[first..first + height].iter().flat_map(|r| r.chars());
        Some(PromptBox {
            text: text
                .skip(usize::from(!cut_above))
                .filter(|c| !c.is_whitespace())
                .collect(),
            at_start: !cut_above && cursor == Some((first, 2)),
            cut_above,
            cut_below: end.is_none(),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.at_start
    }

    pub fn shown(&self) -> Shown {
        match (self.at_start, self.text.is_empty()) {
            (true, true) => Shown::Empty,
            (true, false) => Shown::Suggestion,
            (false, _) => Shown::Text,
        }
    }

    /// Whether `message` stands in it, and nothing else.
    pub fn holds(&self, message: &str) -> bool {
        !self.at_start && !self.cut_above && without_space(message) == self.text
    }

    /// Whether what it shows is `line`, typed into the empty prompt: all of it, its end, or
    /// what the CLI folded up as a paste. What is hidden can only be the rest of it, as long
    /// as no key of the user's came since, which `Prompt` knows.
    pub fn shows(&self, line: &str) -> bool {
        let line = without_space(line);
        if self.at_start || self.text.is_empty() {
            return false;
        }
        self.text == line
            || self.text.chars().count() >= TAIL
                && (line.ends_with(&self.text) || self.cut_below && line.contains(&self.text))
            || folded(&self.text, &line)
    }
}

/// What an orchestrator's screen shows of its prompt.
pub fn shown(prompt: Option<&PromptBox>) -> Shown {
    prompt.map_or(Shown::Nothing, PromptBox::shown)
}

/// What the user is told when a line they asked for was not typed. `again`: what to do then,
/// such as "click Status again".
pub fn refusal(blocked: Blocked, again: &str) -> String {
    let why = match blocked {
        Blocked::Dialog => "The orchestrator is asking you something. Answer it first",
        Blocked::NoPrompt => {
            "The orchestrator shows no prompt. Close the menu or dialog that is open"
        }
        Blocked::Unsent => {
            "There is unsent text in the orchestrator's prompt. Send or delete it first"
        }
        Blocked::Busy => "Something was just typed into the orchestrator. Wait a moment",
    };
    format!("{why}, then {again}.")
}

/// The same when it was typed, but Return was not pressed.
pub fn left_standing(blocked: Blocked) -> &'static str {
    match blocked {
        Blocked::Dialog => {
            "The orchestrator is asking you something. Answer it, then send the text in its \
             prompt yourself."
        }
        _ => {
            "Halyard typed its text but did not send it. Check the orchestrator's prompt, then \
             send or delete it."
        }
    }
}

fn without_space(text: &str) -> String {
    text.split_whitespace().collect()
}

/// Whether `text` is `line` with parts of it folded up: "[Pasted text #1]". claude does that
/// with each piece of about 1000 characters that arrives at once.
fn folded(text: &str, line: &str) -> bool {
    let (mut text, mut line, mut first) = (text, line, true);
    while let Some(at) = text.find("[Paste") {
        let (plain, rest) = text.split_at(at);
        let Some(end) = rest.find(']') else {
            return false;
        };
        line = match line.find(plain) {
            Some(at) if at == 0 || !first => &line[at + plain.len()..],
            _ => return false,
        };
        (text, first) = (&rest[end + 1..], false);
    }
    !first && line.ends_with(text)
}

#[cfg(test)]
mod real_cli;

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn idle() -> Orchestrator {
        Orchestrator {
            wanted: true,
            at_prompt: Some(LONG),
            may_go_on: false,
            on_screen: true,
            in_tool_call: false,
            silent: LONG,
        }
    }

    fn due(label: &str, failed: bool, seconds: u64) -> Due {
        Due {
            label: label.into(),
            failed,
            settled_for: Duration::from_secs(seconds),
        }
    }

    #[test]
    fn an_idle_orchestrator_is_told() {
        let one = [due("#28", false, 5)];
        assert_eq!(
            message(&one, &idle()).as_deref(),
            Some("[Halyard] #28 is in review. Look at it and carry on.")
        );
        let two = [due("web #28", false, 9), due("api #3", true, 5)];
        assert_eq!(
            message(&two, &idle()).as_deref(),
            Some("[Halyard] web #28 is in review, api #3 failed. Look at them and carry on.")
        );
        assert_eq!(message(&[], &idle()), None);
    }

    #[test]
    fn only_an_idle_orchestrator_is_told() {
        let one = [due("#28", false, 60)];
        let idle = idle();
        let cases = [
            (
                "turned off",
                Orchestrator {
                    wanted: false,
                    ..idle
                },
            ),
            // At work, a dialog open, unsent text, or a CLI that cannot tell.
            (
                "not at its prompt",
                Orchestrator {
                    at_prompt: None,
                    ..idle
                },
            ),
            (
                "a menu on the screen",
                Orchestrator {
                    on_screen: false,
                    ..idle
                },
            ),
            (
                "in a tool call",
                Orchestrator {
                    in_tool_call: true,
                    ..idle
                },
            ),
        ];
        for (case, orchestrator) in cases {
            assert!(!orchestrator.can_be_told(), "{case}");
            assert_eq!(message(&one, &orchestrator), None, "{case}");
        }
    }

    #[test]
    fn a_moving_screen_delays_the_message_but_not_for_ever() {
        let one = [due("#28", false, 60)];
        let moving = |idle_for| Orchestrator {
            at_prompt: Some(idle_for),
            silent: Duration::ZERO,
            ..idle()
        };
        assert_eq!(message(&one, &moving(Duration::from_secs(3))), None);
        assert!(moving(Duration::from_secs(3)).can_be_told(), "in a moment");
        assert!(message(&one, &moving(IDLE_ANYWAY)).is_some());
        // A queued prompt may have started another turn, which moves the screen.
        let queued = |silent| Orchestrator {
            may_go_on: true,
            silent,
            ..idle()
        };
        assert_eq!(message(&one, &queued(Duration::ZERO)), None);
        assert!(message(&one, &queued(SILENT)).is_some());
    }

    #[test]
    fn tasks_that_settle_together_go_into_one_message() {
        let close = [due("#1", false, 3), due("#2", false, 1)];
        assert_eq!(message(&close, &idle()), None, "perhaps there are more");
        let steady = [due("#1", false, 10), due("#2", false, 1)];
        assert!(message(&steady, &idle()).is_some());
    }

    #[test]
    fn a_message_is_one_short_line_of_our_words() {
        let odd = [due("a\n\u{1b}[31m b #1", false, 5)];
        let text = message(&odd, &idle()).unwrap();
        assert!(!text.contains(char::is_control), "{text:?}");
        let many: Vec<Due> = (1..=20).map(|n| due(&format!("#{n}"), false, 5)).collect();
        let text = message(&many, &idle()).unwrap();
        assert!(text.contains("#12 is in review, 8 more are done. Look at them"));
        assert!(!text.contains("#13"));
    }

    #[test]
    fn a_task_is_told_once_each_time_it_settles() {
        use TaskState::*;
        let (task, mut ledger) = (TaskId::new(), Ledger::default());
        ledger.changed(task, None, Review);
        assert!(ledger.due(task).is_none(), "it was in review before");

        ledger.changed(task, Some(Running), Review);
        assert!(ledger.due(task).is_some());
        ledger.changed(task, Some(Review), Review);
        assert!(ledger.due(task).is_some(), "another field changed");
        ledger.told(task);
        ledger.changed(task, Some(Review), Review);
        assert!(ledger.due(task).is_none() && ledger.was_told(task));

        ledger.changed(task, Some(Review), Running);
        assert!(!ledger.was_told(task));
        ledger.changed(task, Some(Running), Failed);
        assert!(ledger.due(task).is_some(), "settled again");
    }

    #[test]
    fn what_was_seen_or_moved_on_is_not_told() {
        use TaskState::*;
        let settled = || {
            let (task, mut ledger) = (TaskId::new(), Ledger::default());
            ledger.changed(task, Some(Running), Review);
            (task, ledger)
        };
        // Looked at, or returned by `wait_for_tasks`.
        let (task, mut ledger) = settled();
        ledger.seen(task);
        assert!(ledger.due(task).is_none());
        // Merged, cancelled, retried.
        for next in [Done, Cancelled, Running, Backlog] {
            let (task, mut ledger) = settled();
            ledger.changed(task, Some(Review), next);
            assert!(ledger.due(task).is_none(), "{next:?}");
        }
        let (task, mut ledger) = settled();
        ledger.retain(|t| t != task);
        assert!(ledger.due(task).is_none());
    }

    fn screen(rows: &[&str]) -> Vec<String> {
        rows.iter().map(|r| r.to_string()).collect()
    }

    const LINE: &str = "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}";

    #[test]
    fn the_prompt_is_found_on_the_screen() {
        let find = |text: &[&str], cursor| {
            let mut rows = vec!["\u{276f} Reply with ok", "", "\u{23fa} ok", LINE];
            rows.extend(text);
            rows.extend([LINE, "  manual mode on"]);
            PromptBox::find_in(&screen(&rows), cursor)
        };
        let empty = find(&["\u{276f}\u{a0}"], Some((4, 2))).unwrap();
        assert!(empty.is_empty());
        // A suggestion stands behind the cursor.
        let suggests = find(&["\u{276f}\u{a0}check x1"], Some((4, 2))).unwrap();
        assert!(suggests.is_empty() && !suggests.holds("check x1"));
        let draft = find(&["\u{276f} hello"], Some((4, 7))).unwrap();
        assert!(!draft.is_empty() && draft.holds("hello") && !draft.holds("hell"));
        let wrapped = find(&["\u{276f} [Halyard] #1 is", "  in review."], Some((5, 12)));
        assert!(wrapped.unwrap().holds("[Halyard] #1 is in review."));
        // The cursor is hidden.
        assert!(!find(&["\u{276f} "], None).unwrap().is_empty());
    }

    #[test]
    fn the_prompt_says_what_stands_in_it() {
        let shown = |text: &str, cursor| {
            let rows = screen(&[LINE, text, LINE]);
            PromptBox::find_in(&rows, cursor).unwrap().shown()
        };
        assert_eq!(shown("\u{276f}\u{a0}", Some((1, 2))), Shown::Empty);
        assert_eq!(shown("\u{276f} check x1", Some((1, 2))), Shown::Suggestion);
        assert_eq!(shown("\u{276f} hello", Some((1, 7))), Shown::Text);
        // Spaces, and a cursor that is not to be seen.
        assert_eq!(shown("\u{276f}    ", Some((1, 5))), Shown::Text);
        assert_eq!(shown("\u{276f} ", None), Shown::Text);
    }

    const LONG_LINE: &str = "Wrap up this session: check the docs. Then call save_handoff with a \
        note for the next session. Tell the user in one line that the wrap-up is done.";

    #[test]
    fn a_long_line_is_known_by_its_end() {
        let more = format!("{LINE} \u{2191} 5 more {LINE}");
        let find = |rows: &[&str], cursor| PromptBox::find_in(&screen(rows), Some(cursor)).unwrap();
        let end = [
            more.as_str(),
            "  note for the next session. Tell the user in one",
            "  line that the wrap-up is done.",
            LINE,
        ];
        let claude = find(&end, (2, 32));
        assert!(claude.shows(LONG_LINE));
        assert!(!claude.holds(LONG_LINE) && !claude.is_empty());
        assert_eq!(claude.shown(), Shown::Text);
        // The cursor at the start of what shows is not at the start of the text.
        assert_eq!(find(&end, (1, 2)).shown(), Shown::Text);
        // In a very low terminal the end is cut off as well.
        assert!(find(&end[..2], (1, 50)).shows(LONG_LINE));
        // copilot does not say that there is more.
        let copilot = find(&[LINE, "\u{276f} that the wrap-up is done.", LINE], (1, 28));
        assert!(copilot.shows(LONG_LINE) && !copilot.holds(LONG_LINE));

        let and_more = [more.as_str(), "  that the wrap-up is done. And this", LINE];
        assert!(!find(&and_more, (1, 36)).shows(LONG_LINE));
        let short = find(&[LINE, "\u{276f} done.", LINE], (1, 7));
        assert!(!short.shows(LONG_LINE) && short.shows("done."));
        // A suggestion with the same words.
        assert!(!find(&[LINE, "\u{276f} done.", LINE], (1, 2)).shows("done."));
    }

    #[test]
    fn a_line_folded_up_as_a_paste_is_known() {
        let shows = |text: &str| {
            let row = format!("\u{276f} {text}");
            let rows = screen(&[LINE, &row, LINE]);
            let shown = PromptBox::find_in(&rows, Some((1, 9))).unwrap();
            shown.shows(LONG_LINE)
        };
        assert!(shows("[Pasted text #1]"));
        assert!(shows("[Pasted text #1 +2 lines][Pasted text #2]"));
        assert!(shows("[Paste #1 - 30 lines] that the wrap-up is done."));
        assert!(shows("Wrap up this session: [Pasted text #3] done."));
        for other in [
            "hello [Pasted text #1]",
            "[Pasted text #1] hello",
            "this session: [Pasted text #1]",
            "[Pasted text",
        ] {
            assert!(!shows(other), "{other}");
        }
    }

    #[test]
    fn a_refusal_says_what_to_do() {
        assert_eq!(
            refusal(Blocked::Dialog, "click Status again"),
            "The orchestrator is asking you something. Answer it first, then click Status again."
        );
        assert_eq!(
            refusal(Blocked::Unsent, "click Wrap up again"),
            "There is unsent text in the orchestrator's prompt. Send or delete it first, then \
             click Wrap up again."
        );
        assert_eq!(shown(None), Shown::Nothing);
    }

    #[test]
    fn a_dialog_above_the_prompt_leaves_it_visible() {
        let rows = [
            LINE,
            " Bash command",
            " Do you want to proceed?",
            "   1. Yes",
            "  Send or clear your message to answer",
            LINE,
            "\u{276f} draft",
            LINE,
        ];
        let shown = PromptBox::find_in(&screen(&rows), Some((6, 7)));
        assert_eq!(shown.unwrap().shown(), Shown::Text);
    }

    #[test]
    fn dialogs_and_menus_are_no_prompt() {
        let permission = [
            "\u{276f} Run it",
            LINE,
            " Bash command",
            "  touch x",
            " Do you want to proceed?",
            " \u{276f} 1. Yes",
            "   2. No",
        ];
        assert_eq!(PromptBox::find_in(&screen(&permission), None), None);
        // copilot's model menu has a line to search in.
        let line = format!(" {LINE}");
        let menu = [line.as_str(), " \u{276f}  Search models", line.as_str()];
        assert_eq!(PromptBox::find_in(&screen(&menu), Some((1, 4))), None);
        assert_eq!(PromptBox::find_in(&[], None), None);
    }
}
