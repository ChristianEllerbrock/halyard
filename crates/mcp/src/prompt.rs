//! Whether an orchestrator's CLI stands at an empty prompt, so that Halyard can type a message
//! into it. A silent terminal does not tell: a permission dialog is silent too, and Return
//! would accept what it highlights. So the CLI has to say it: hooks set for this one session
//! (`launcher::signal_setup`) call `POST /signal/<session>/<word>` on its MCP server, behind
//! the same token. What the user types is noted next to it, as text that stands unsent in the
//! prompt must be left alone. Nothing of a hook's report is kept but the state.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
            // The CLIs put their own prompts into a tag. In doubt it is not the user's.
            "submitted" => Signal::Submitted {
                by_cli: text("prompt").is_none_or(|p| p.trim_start().starts_with('<')),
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
}

#[derive(Debug)]
struct State {
    /// The CLI session that is listened to; one that was replaced has nothing to say.
    session: u32,
    /// Since when the turn is over; `None` during one, and before the first has ended.
    idle_since: Option<Instant>,
    /// Who has a dialog open.
    dialogs: HashSet<Option<String>>,
    input: Input,
}

/// The prompt of one server's orchestrator.
#[derive(Debug)]
pub struct Prompt(Mutex<State>);

impl Default for Prompt {
    fn default() -> Self {
        Self(Mutex::new(State {
            session: 0,
            idle_since: None,
            dialogs: HashSet::new(),
            input: Input::Empty,
        }))
    }
}

impl State {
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
        *s = State {
            session: s.session + 1,
            idle_since: None,
            dialogs: HashSet::new(),
            input: Input::Empty,
        };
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
                if !by_cli && s.input == Input::Entered {
                    s.input = Input::Empty;
                    // Nobody can send a prompt past an open dialog.
                    s.dialogs.clear();
                }
            }
            Signal::Idle => {
                s.idle_since = Some(Instant::now());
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
                s.dialogs.insert(agent);
            }
            Signal::AgentDone { agent } => {
                s.dialogs.remove(&agent);
            }
        }
    }

    /// The user (or a button of Halyard's) sent `bytes` to the terminal. `on_screen`: whether
    /// it shows the prompt; if not, and a dialog is known to be open, they are for that.
    pub fn typed(&self, bytes: &[u8], on_screen: bool) {
        let mut s = self.state();
        if !on_screen && !s.dialogs.is_empty() {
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

    /// Halyard types a message now. False: it must not.
    pub fn begin(&self) -> bool {
        let mut s = self.state();
        let ready = s.ready();
        if ready {
            s.input = Input::Ours;
        }
        ready
    }

    /// Whether nothing happened since [`Prompt::begin`] that Return would interfere with.
    pub fn may_send(&self) -> bool {
        let s = self.state();
        s.input == Input::Ours && s.idle_since.is_some() && s.dialogs.is_empty()
    }

    /// End what [`Prompt::begin`] began: Return follows, or the text is left standing.
    pub fn end(&self, sent: bool) {
        let mut s = self.state();
        if s.input == Input::Ours {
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
        assert!(p.begin() && p.may_send());
        assert!(!p.begin(), "one at a time");
        p.end(true);
        assert!(p.ready().is_none() && !p.may_send(), "until it is taken");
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
            assert!(!p.may_send());
            p.end(false);
            p.signal(n, Signal::Idle);
            assert!(p.ready().is_none(), "the text still stands there");
        }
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
