//! Whether an orchestrator's CLI stands at an empty prompt, so that Halyard can type a message
//! into it. A silent terminal does not tell: a permission dialog is silent too, and Return
//! would accept what it highlights. So the CLI has to say it: hooks set for this one session
//! (`launcher::signal_setup`) call `POST /signal/<session>/<word>` on its MCP server, behind
//! the same token. What the user types is noted next to it, as text that stands unsent in the
//! prompt must be left alone. Nothing of a hook's report is kept but the state.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// After a key, the screen may not show yet what it did. It is also the time in which the next
/// of several dialogs comes up once one is answered (claude: 0.2 s).
const SETTLE: Duration = Duration::from_secs(2);

/// What the CLI's screen shows of its prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// No prompt: a dialog or a menu took its place, or the CLI is still starting.
    Nothing,
    Empty,
    /// The text cursor stands before some text: the CLI suggests it, or it is the user's.
    Suggestion,
    Text,
}

/// Why a line the user asked for with a button is not typed, or not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// A dialog waits for the user's answer.
    Dialog,
    /// The screen shows no prompt.
    NoPrompt,
    /// Text of the user's stands in the prompt, or may.
    Unsent,
    /// A key was pressed, or Halyard typed, a moment ago.
    Busy,
}

/// What a hook reports. `agent` is the sub-agent it is about, `None` for the CLI's own turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    /// A prompt was taken in and a turn starts, or goes on with it. `by_cli`: the CLI wrote
    /// it itself, such as the news that a command in the background is done.
    Submitted { by_cli: bool },
    /// The turn ended by itself.
    Idle,
    /// A tool is about to run.
    Tool { agent: Option<String> },
    /// A tool ran, so a dialog about it is answered.
    ToolDone { agent: Option<String> },
    /// A dialog asks the user something.
    Dialog { agent: Option<String> },
    /// A sub-agent is done.
    AgentDone { agent: Option<String> },
}

impl Signal {
    /// The signal for the last part of the address a hook calls, and the report it sends.
    pub(crate) fn parse(word: &str, report: &serde_json::Value) -> Option<Signal> {
        let text = |key: &str| report.get(key).and_then(serde_json::Value::as_str);
        let agent = text("agent_id")
            .or_else(|| text("agentId"))
            .map(str::to_string);
        Some(match word {
            // The CLIs put their own prompts into a tag, but claude also what was pasted. In
            // doubt it is not the user's.
            "submitted" => Signal::Submitted {
                by_cli: text("prompt").is_none_or(|p| {
                    let p = p.trim_start();
                    p.starts_with('<') && !p.starts_with("<pasted_content")
                }),
            },
            "idle" if agent.is_none() => Signal::Idle,
            "tool" => Signal::Tool { agent },
            "tool-done" => Signal::ToolDone { agent },
            "dialog" => Signal::Dialog { agent },
            "agent-done" | "idle" => Signal::AgentDone { agent },
            _ => return None,
        })
    }
}

/// What stands in the CLI's prompt, as far as it is known from the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    Empty,
    /// Perhaps something: a key was pressed since the last prompt the CLI took in.
    Unsent,
    /// Return was the last key, but the CLI has not said that it took a prompt in: it may
    /// have opened a menu instead ("/model"), or a new line.
    Entered,
    /// Halyard's own message, not sent yet.
    Ours,
    /// The same for a line that the user asked for with a button.
    Asked,
}

#[derive(Debug)]
struct State {
    /// The CLI session that is listened to; one that was replaced has nothing to say.
    session: u32,
    /// Since when the turn is over; `None` during one, and before the first has ended.
    idle_since: Option<Instant>,
    /// Whose dialogs were reported, and whether the user has pressed a key for them since. The
    /// CLIs do not report an answer: only that the tool has run, which can take long, and
    /// nothing at all if the user declined.
    dialogs: HashMap<Option<String>, bool>,
    input: Input,
    last_key: Option<Instant>,
    in_turn: bool,
    /// Prompts taken in during a turn. claude reports such a prompt at once, but not whether
    /// the turn takes it up or another turn follows for it.
    queued: u32,
    /// The turn is over, but one for a queued prompt may have begun.
    may_go_on: bool,
}

/// The prompt of one server's orchestrator.
#[derive(Debug)]
pub struct Prompt(Mutex<State>);

impl Default for Prompt {
    fn default() -> Self {
        Self(Mutex::new(State::new(0)))
    }
}

impl State {
    fn new(session: u32) -> Self {
        Self {
            session,
            idle_since: None,
            dialogs: HashMap::new(),
            input: Input::Empty,
            last_key: None,
            in_turn: false,
            queued: 0,
            may_go_on: false,
        }
    }

    fn asks(&self) -> bool {
        self.dialogs.values().any(|answered| !answered)
    }

    /// Whether something was typed too recently to trust the screen.
    fn unsettled(&self) -> bool {
        self.last_key.is_some_and(|at| at.elapsed() < SETTLE)
    }

    fn ready(&self) -> bool {
        self.idle_since.is_some() && self.dialogs.is_empty() && self.input == Input::Empty
    }
}

impl Prompt {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().expect("prompt lock")
    }

    /// A CLI is about to start: forget the last one. Returns the number its hooks report with.
    pub fn new_session(&self) -> u32 {
        let mut s = self.state();
        *s = State::new(s.session + 1);
        s.session
    }

    pub fn signal(&self, session: u32, signal: Signal) {
        let mut s = self.state();
        if s.session != session {
            return;
        }
        match signal {
            Signal::Submitted { by_cli } => {
                s.idle_since = None;
                if !by_cli && (s.in_turn || s.may_go_on) {
                    s.queued += 1;
                }
                s.in_turn = true;
                if !by_cli && s.input == Input::Entered {
                    s.input = Input::Empty;
                    // Those that were declined. An open one stays: claude lets text that
                    // stood in the prompt before be sent past it.
                    s.dialogs.retain(|_, answered| !*answered);
                }
            }
            Signal::Idle => {
                s.idle_since = Some(Instant::now());
                s.in_turn = false;
                s.may_go_on = s.queued > 0;
                s.queued = s.queued.saturating_sub(1);
                s.dialogs.remove(&None);
            }
            // After a turn's end, this is a hook of the user's that made it go on.
            Signal::Tool { agent: None } => s.idle_since = None,
            Signal::Tool { .. } => {}
            Signal::ToolDone { agent } => {
                if agent.is_none() {
                    s.idle_since = None;
                }
                s.dialogs.remove(&agent);
            }
            Signal::Dialog { agent } => {
                if agent.is_none() {
                    s.idle_since = None;
                }
                s.dialogs.insert(agent, false);
                if matches!(s.input, Input::Ours | Input::Asked) {
                    // Also if it is answered before Return is due.
                    s.input = Input::Unsent;
                }
            }
            Signal::AgentDone { agent } => {
                s.dialogs.remove(&agent);
            }
        }
    }

    /// The user (or Halyard for a CLI that reports nothing) sent `bytes` to the terminal.
    /// `on_screen`: whether it shows the prompt; if not, and a dialog is known to be open, they
    /// are for that.
    pub fn typed(&self, bytes: &[u8], on_screen: bool) {
        let mut s = self.state();
        s.last_key = Some(Instant::now());
        let ours = matches!(s.input, Input::Ours | Input::Asked);
        if !on_screen && !s.dialogs.is_empty() {
            s.dialogs.values_mut().for_each(|answered| *answered = true);
            if ours {
                s.input = Input::Unsent;
            }
            return;
        }
        s.input = if bytes == b"\r" {
            Input::Entered
        } else {
            Input::Unsent
        };
    }

    /// How long the CLI has stood at an empty prompt; `None` if it does not, or if that is not
    /// certain.
    pub fn ready(&self) -> Option<Duration> {
        let s = self.state();
        s.idle_since.filter(|_| s.ready()).map(|at| at.elapsed())
    }

    /// Whether a turn may run although the CLI said that it is idle: a prompt was queued during
    /// the last one. The screen has to be still then.
    pub fn may_go_on(&self) -> bool {
        self.state().may_go_on
    }

    /// Halyard types a message of its own now. False: it must not.
    pub fn begin(&self) -> bool {
        let mut s = self.state();
        let ready = s.ready();
        if ready {
            s.input = Input::Ours;
        }
        ready
    }

    /// Halyard types a line now that the user asked for with a button. Unlike for its own
    /// message, the CLI may be in the middle of a turn: it queues the line. So the screen
    /// counts here for what no hook reports: that a menu was closed, a dialog declined, a
    /// draft deleted.
    pub fn begin_asked(&self, shown: Shown) -> Result<(), Blocked> {
        let mut s = self.state();
        if matches!(s.input, Input::Ours | Input::Asked) {
            return Err(Blocked::Busy);
        }
        if s.asks() {
            return Err(Blocked::Dialog);
        }
        let sent = s.input == Input::Entered && s.unsettled();
        match shown {
            Shown::Nothing => return Err(Blocked::NoPrompt),
            Shown::Text if sent => return Err(Blocked::Busy),
            Shown::Text => return Err(Blocked::Unsent),
            // Nobody has typed: it is not the user's.
            Shown::Suggestion if s.input != Input::Empty => return Err(Blocked::Unsent),
            Shown::Suggestion | Shown::Empty => {}
        }
        if s.unsettled() && (s.input != Input::Empty || !s.dialogs.is_empty()) {
            return Err(Blocked::Busy);
        }
        s.input = Input::Asked;
        Ok(())
    }

    /// Whether nothing happened since [`Prompt::begin`] or [`Prompt::begin_asked`] that Return
    /// would interfere with.
    pub fn may_send(&self) -> Result<(), Blocked> {
        let s = self.state();
        let fine = match s.input {
            Input::Ours => s.idle_since.is_some() && s.dialogs.is_empty(),
            Input::Asked => !s.asks(),
            _ => false,
        };
        match fine {
            true => Ok(()),
            false if s.asks() => Err(Blocked::Dialog),
            false => Err(Blocked::Unsent),
        }
    }

    /// End what [`Prompt::begin`] or [`Prompt::begin_asked`] began: Return follows, or the text
    /// is left standing.
    pub fn end(&self, sent: bool) {
        let mut s = self.state();
        if matches!(s.input, Input::Ours | Input::Asked) {
            s.last_key = Some(Instant::now());
            s.input = if sent { Input::Entered } else { Input::Unsent };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const USER: Signal = Signal::Submitted { by_cli: false };
    const CLI: Signal = Signal::Submitted { by_cli: true };

    fn main_dialog() -> Signal {
        Signal::Dialog { agent: None }
    }

    /// A session whose first turn has ended.
    fn at_prompt() -> (Prompt, u32) {
        let p = Prompt::default();
        let n = p.new_session();
        p.signal(n, USER);
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_some());
        (p, n)
    }

    #[test]
    fn ready_only_between_turns() {
        let p = Prompt::default();
        let n = p.new_session();
        assert!(p.ready().is_none(), "nothing is known yet");
        p.signal(n, USER);
        assert!(p.ready().is_none());
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_some());
        p.signal(n, CLI);
        assert!(p.ready().is_none(), "a turn of its own");
        p.signal(n, Signal::Idle);
        p.signal(n, Signal::Tool { agent: None });
        assert!(p.ready().is_none(), "it went on");
    }

    #[test]
    fn an_interrupted_turn_is_not_an_ended_one() {
        let (p, n) = at_prompt();
        p.signal(n, USER);
        p.typed(b"\x1b", true);
        assert!(p.ready().is_none());
    }

    #[test]
    fn typed_text_is_unsent_until_the_cli_took_it() {
        let (p, n) = at_prompt();
        p.typed(b"h", true);
        assert!(p.ready().is_none());
        p.typed(b"\x7f", true);
        assert!(p.ready().is_none(), "deleting it again is no proof");
        // A turn of the CLI's own says nothing about the user's text.
        p.signal(n, CLI);
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_none());
        p.typed(b"\r", true);
        assert!(p.ready().is_none(), "not taken yet");
        p.signal(n, USER);
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_some());
    }

    #[test]
    fn a_menu_opened_by_a_command_is_no_sent_prompt() {
        let (p, n) = at_prompt();
        p.typed(b"/model", true);
        p.typed(b"\r", true);
        p.signal(n, CLI);
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_none());
    }

    #[test]
    fn typing_ahead_while_a_prompt_is_taken_counts() {
        let (p, n) = at_prompt();
        p.typed(b"\r", true);
        p.typed(b"x", true);
        p.signal(n, USER);
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_none());
    }

    #[test]
    fn answering_a_dialog_leaves_the_prompt_empty() {
        let (p, n) = at_prompt();
        p.signal(n, USER);
        p.signal(n, main_dialog());
        p.typed(b"2", false);
        p.typed(b"\r", false);
        p.signal(n, Signal::ToolDone { agent: None });
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_some());
        // Text that is typed as soon as the dialog has closed is for the prompt.
        p.signal(n, main_dialog());
        p.typed(b"\r", false);
        p.typed(b"x", true);
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_none());
    }

    #[test]
    fn a_sub_agents_dialog_blocks_after_the_turn() {
        let (p, n) = at_prompt();
        let agent = || Some("a1".to_string());
        p.signal(n, Signal::Dialog { agent: agent() });
        assert!(p.ready().is_none());
        p.signal(n, Signal::Idle);
        p.signal(n, Signal::ToolDone { agent: None });
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_none(), "another one's tool");
        p.signal(n, Signal::ToolDone { agent: agent() });
        assert!(p.ready().is_some());
        p.signal(n, Signal::Dialog { agent: agent() });
        p.signal(n, Signal::AgentDone { agent: agent() });
        assert!(p.ready().is_some());
    }

    #[test]
    fn a_message_is_sent_unless_something_comes_between() {
        let (p, n) = at_prompt();
        assert!(p.begin() && p.may_send().is_ok());
        assert!(!p.begin(), "one at a time");
        p.end(true);
        assert!(
            p.ready().is_none() && p.may_send().is_err(),
            "until it is taken"
        );
        p.signal(n, USER);
        p.signal(n, Signal::Idle);

        type Between = fn(&Prompt, u32);
        let between: [Between; 3] = [
            |p, _| p.typed(b"x", true),
            |p, n| p.signal(n, CLI),
            |p, n| {
                let agent = Some("a".into());
                p.signal(n, Signal::Dialog { agent });
            },
        ];
        for happens in between {
            let (p, n) = at_prompt();
            assert!(p.begin());
            happens(&p, n);
            assert!(p.may_send().is_err());
            p.end(false);
            p.signal(n, Signal::Idle);
            assert!(p.ready().is_none(), "the text still stands there");
        }
    }

    /// As if the last key was some time ago.
    fn settle(p: &Prompt) {
        p.state().last_key = Instant::now().checked_sub(SETTLE);
    }

    /// What a button's line gets, without keeping it.
    fn asked(p: &Prompt, shown: Shown) -> Result<(), Blocked> {
        let input = p.state().input;
        let answer = p.begin_asked(shown);
        p.state().input = input;
        answer
    }

    fn sub_dialog() -> Signal {
        let agent = Some("a1".to_string());
        Signal::Dialog { agent }
    }

    #[test]
    fn a_buttons_line_may_come_during_a_turn() {
        let (p, n) = at_prompt();
        for shown in [Shown::Empty, Shown::Suggestion] {
            assert_eq!(asked(&p, shown), Ok(()), "idle");
        }
        p.signal(n, USER);
        p.signal(n, Signal::Tool { agent: None });
        assert_eq!(p.begin_asked(Shown::Empty), Ok(()), "in a turn");
        assert!(!p.begin() && p.begin_asked(Shown::Empty) == Err(Blocked::Busy));
        p.signal(n, Signal::ToolDone { agent: None });
        assert_eq!(p.may_send(), Ok(()));
        p.end(true);
        // claude: taken in at once. Then all is as after a prompt of the user's.
        p.signal(n, USER);
        assert_eq!(asked(&p, Shown::Empty), Ok(()));
        p.signal(n, Signal::Idle);
        assert!(p.ready().is_some());
    }

    #[test]
    fn a_buttons_line_waits_for_an_open_dialog() {
        for dialog in [main_dialog, sub_dialog] {
            let (p, n) = at_prompt();
            p.signal(n, USER);
            p.signal(n, dialog());
            // claude shows the prompt next to a dialog while text stands in it.
            for shown in [Shown::Nothing, Shown::Empty, Shown::Text] {
                assert_eq!(asked(&p, shown), Err(Blocked::Dialog));
            }
            // Approved: that is not reported until the tool has run.
            p.typed(b"\r", false);
            assert_eq!(asked(&p, Shown::Nothing), Err(Blocked::NoPrompt), "another");
            assert_eq!(asked(&p, Shown::Empty), Err(Blocked::Busy), "or it comes");
            settle(&p);
            assert_eq!(asked(&p, Shown::Empty), Ok(()));
            assert!(p.ready().is_none(), "no message of our own for that");
            p.signal(n, dialog());
            assert_eq!(asked(&p, Shown::Empty), Err(Blocked::Dialog), "a new one");
        }
    }

    #[test]
    fn a_buttons_line_leaves_menus_and_drafts_alone() {
        let (p, _) = at_prompt();
        assert_eq!(asked(&p, Shown::Nothing), Err(Blocked::NoPrompt));
        p.typed(b"x", true);
        assert_eq!(asked(&p, Shown::Empty), Err(Blocked::Busy), "not drawn yet");
        settle(&p);
        assert_eq!(asked(&p, Shown::Text), Err(Blocked::Unsent));
        // The cursor was moved to the start.
        assert_eq!(asked(&p, Shown::Suggestion), Err(Blocked::Unsent));
        assert_eq!(asked(&p, Shown::Empty), Ok(()), "deleted again");
        // "/model" and Return, then Esc.
        p.typed(b"\r", true);
        assert_eq!(asked(&p, Shown::Text), Err(Blocked::Busy));
        settle(&p);
        assert_eq!(asked(&p, Shown::Nothing), Err(Blocked::NoPrompt));
        assert_eq!(asked(&p, Shown::Empty), Ok(()));
    }

    #[test]
    fn a_buttons_line_is_not_sent_after_a_key_or_a_dialog() {
        let typed = || {
            let (p, n) = at_prompt();
            p.signal(n, USER);
            assert_eq!(p.begin_asked(Shown::Empty), Ok(()));
            (p, n)
        };
        let (p, _) = typed();
        p.typed(b"x", true);
        assert_eq!(p.may_send(), Err(Blocked::Unsent));
        for dialog in [main_dialog, sub_dialog] {
            let (p, n) = typed();
            p.signal(n, dialog());
            assert_eq!(p.may_send(), Err(Blocked::Dialog));
            p.typed(b"\r", false);
            assert_eq!(p.may_send(), Err(Blocked::Unsent), "answered meanwhile");
            p.end(false);
            settle(&p);
            assert_eq!(asked(&p, Shown::Text), Err(Blocked::Unsent));
        }
    }

    #[test]
    fn an_open_dialog_outlasts_a_prompt_sent_past_it() {
        let (p, n) = at_prompt();
        p.signal(n, USER);
        p.typed(b"x", true);
        p.signal(n, main_dialog());
        p.typed(b"\r", true);
        p.signal(n, USER);
        settle(&p);
        assert_eq!(asked(&p, Shown::Empty), Err(Blocked::Dialog));
        // Declined, which nothing reports; the next prompt settles it.
        p.typed(b"\x1b", false);
        p.typed(b"go on", true);
        p.typed(b"\r", true);
        p.signal(n, USER);
        assert_eq!(asked(&p, Shown::Empty), Ok(()));
    }

    #[test]
    fn a_turn_may_follow_for_each_queued_prompt() {
        let (p, n) = at_prompt();
        assert!(!p.may_go_on());
        p.signal(n, USER);
        p.signal(n, USER);
        p.signal(n, USER);
        for more in [true, true, false] {
            p.signal(n, Signal::Idle);
            assert_eq!(p.may_go_on(), more);
        }
        // One that is queued while such a turn runs unnoticed.
        p.signal(n, USER);
        p.signal(n, USER);
        p.signal(n, Signal::Idle);
        p.signal(n, USER);
        p.signal(n, Signal::Idle);
        assert!(p.may_go_on());
        p.signal(n, Signal::Idle);
        assert!(!p.may_go_on());
    }

    #[test]
    fn a_replaced_session_is_not_heard() {
        let (p, old) = at_prompt();
        let new = p.new_session();
        p.signal(old, Signal::Idle);
        assert!(p.ready().is_none());
        p.signal(new, Signal::Idle);
        assert!(p.ready().is_some());
    }

    #[test]
    fn reports_are_read_for_the_state_only() {
        let parse = |word, report| Signal::parse(word, &report);
        assert_eq!(parse("submitted", json!({"prompt": "go on"})), Some(USER));
        let pasted = "\n\n<pasted_content id=\"ed54\">\nWrap up\n</pasted_content>";
        assert_eq!(parse("submitted", json!({"prompt": pasted})), Some(USER));
        for own in [
            json!({"prompt": "<task-notification>\n<task-id>b</task-id>"}),
            json!({"prompt": "<system_notification>\nShell"}),
            json!({}),
        ] {
            assert_eq!(parse("submitted", own), Some(CLI));
        }
        assert_eq!(parse("idle", json!({})), Some(Signal::Idle));
        let agent = Some("a1".to_string());
        for (key, word) in [("agent_id", "dialog"), ("agentId", "dialog")] {
            let agent = agent.clone();
            assert_eq!(
                parse(word, json!({key: "a1"})),
                Some(Signal::Dialog { agent })
            );
        }
        assert_eq!(
            parse("idle", json!({"agent_id": "a1"})),
            Some(Signal::AgentDone { agent }),
            "a sub-agent's end is not the turn's"
        );
        assert_eq!(parse("other", json!({})), None);
    }
}
