//! Small display formatting helpers.

use crate::zoom::zpx;
use chrono::{DateTime, Utc};
use gpui_kit::component::Theme;
use gpui_kit::gpui::Hsla;
use orch_core::model::TaskState;

/// "just now", "5m ago", "3h ago", "2d ago", "4mo ago", "1y ago" for an ISO 8601 time.
pub fn relative_time(iso: &str) -> String {
    let Ok(t) = DateTime::parse_from_rfc3339(iso) else {
        return String::new();
    };
    let secs = (Utc::now() - t.with_timezone(&Utc)).num_seconds().max(0);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86399 => format!("{}h ago", secs / 3600),
        86400..=2591999 => format!("{}d ago", secs / 86400),
        2592000..=31535999 => format!("{}mo ago", secs / 2592000),
        _ => format!("{}y ago", secs / 31536000),
    }
}

/// A task's state in words, as in the thread's header and the Inspector.
pub fn state_label(state: TaskState) -> &'static str {
    match state {
        TaskState::Note => "Note",
        TaskState::Backlog => "Queued",
        TaskState::Running => "Working",
        TaskState::Review => "In review",
        TaskState::Done => "Done",
        TaskState::Failed => "Failed",
        TaskState::Cancelled => "Cancelled",
    }
}

/// Where the dialog for saving an export starts.
pub fn downloads() -> std::path::PathBuf {
    let home = std::env::home_dir().unwrap_or_else(|| "/".into());
    let downloads = home.join("Downloads");
    if downloads.is_dir() { downloads } else { home }
}

/// Background of a selected or active row in lists and the Projects view: a blue tint that
/// stands out on the dark panels (the theme's list colors are too faint there).
pub fn selection_bg(theme: &Theme) -> Hsla {
    theme.primary.opacity(0.25)
}

/// A task's number (see `AppModel::task_label`) as a small pill: "#12" or "backend #12".
pub fn number_pill(
    label: impl Into<gpui_kit::gpui::SharedString>,
    theme: &Theme,
) -> gpui_kit::gpui::Div {
    use gpui_kit::gpui::{ParentElement as _, Styled as _, div};
    div()
        .flex_none()
        .px(zpx(5.))
        .rounded(zpx(4.))
        // Tinted with the text color so it shows on every surface (cards, side columns, header).
        .bg(theme.muted_foreground.opacity(0.18))
        .text_xs()
        .text_color(theme.muted_foreground)
        .font_family(theme.mono_font_family.clone())
        .child(label.into())
}

/// Color for a git file status letter (A/M/D/R/C/T/?/U).
pub fn status_color(status: char, theme: &Theme) -> Hsla {
    match status {
        'A' | '?' => theme.green,
        'D' => theme.red,
        'M' | 'T' => theme.yellow,
        'R' | 'C' => theme.blue,
        'U' => theme.magenta,
        _ => theme.muted_foreground,
    }
}

/// Lane colors of the commit graph, cycling.
pub fn lane_color(i: usize, theme: &Theme) -> Hsla {
    let palette = [
        theme.blue,
        theme.magenta,
        theme.green,
        theme.yellow,
        theme.cyan,
        theme.red,
    ];
    palette[i % palette.len()]
}

/// An agent's color, the same on the Board and in the Graph.
pub fn agent_color(agent: &str, theme: &Theme) -> Hsla {
    lane_color(agent.bytes().map(usize::from).sum(), theme)
}

/// What tells an author apart: the email, or the name if there is none.
pub fn person_key(name: &str, email: &str) -> String {
    let email = email.trim();
    if email.is_empty() { name } else { email }
        .trim()
        .to_lowercase()
}

/// Which of `PERSON_COLORS` a person has. Must not change between builds: the color would.
fn person_index(key: &str) -> usize {
    // FNV-1a; the standard library's hasher may change.
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    ((hash ^ (hash >> 32)) % PERSON_COLORS) as usize
}

/// 12 hues, each strong and soft. Not evenly spaced: greens look alike over a wide range.
const PERSON_COLORS: u64 = 24;
const PERSON_HUES: [f32; 12] = [
    0., 22., 45., 75., 130., 170., 195., 215., 245., 275., 300., 332.,
];

/// The color behind a person's initials in the Graph: the same in every repository.
pub fn person_color(key: &str, theme: &Theme) -> Hsla {
    let ix = person_index(key);
    let hue = PERSON_HUES[ix % 12] / 360.;
    let (saturation, lightness) = match (theme.mode.is_dark(), ix < 12) {
        (true, true) => (0.75, 0.65),
        (true, false) => (0.35, 0.72),
        (false, true) => (0.75, 0.40),
        (false, false) => (0.35, 0.45),
    };
    gpui_kit::gpui::hsla(hue, saturation, lightness, 1.)
}

/// Initials for a graph dot: "Jane Doe" → "JD", "grok" → "G".
pub fn initials(name: &str) -> String {
    let mut words = name.split_whitespace().filter_map(|w| w.chars().next());
    match (words.next(), words.next_back()) {
        (Some(a), Some(b)) => format!("{}{}", a, b).to_uppercase(),
        (Some(a), None) => a.to_uppercase().to_string(),
        _ => "?".into(),
    }
}

/// Compact token count: "950 tok", "12.3k tok", "1.2M tok".
pub fn fmt_tokens(n: u64) -> String {
    if n < 1_000 {
        format!("{n} tok")
    } else if n < 1_000_000 {
        format!("{:.1}k tok", n as f64 / 1_000.0)
    } else {
        format!("{:.1}M tok", n as f64 / 1_000_000.0)
    }
}

/// An extra-small spinning loader, for work in progress (a running task or tool call).
pub fn spinner(color: Hsla) -> gpui_kit::component::spinner::Spinner {
    use gpui_kit::component::Sizable as _;
    gpui_kit::component::spinner::Spinner::new()
        .icon(gpui_kit::assets::IconName::LoaderCircle)
        .xsmall()
        .color(color)
        .ease(gpui_kit::gpui::linear)
}

#[cfg(test)]
mod tests {
    use super::{fmt_tokens, initials, person_index, person_key, state_label};
    use orch_core::model::TaskState;

    #[test]
    fn states_in_words() {
        for (state, words) in [
            (TaskState::Note, "Note"),
            (TaskState::Backlog, "Queued"),
            (TaskState::Running, "Working"),
            (TaskState::Review, "In review"),
            (TaskState::Done, "Done"),
            (TaskState::Failed, "Failed"),
            (TaskState::Cancelled, "Cancelled"),
        ] {
            assert_eq!(state_label(state), words);
        }
    }

    #[test]
    fn a_person_keeps_their_color() {
        let key = person_key("Jane Doe", " Jane@Example.com ");
        assert_eq!(key, person_key("J. Doe", "jane@example.com"));
        assert_eq!(person_key("Jane Doe", ""), "jane doe");
        // Fixed on purpose: a new number would change everybody's color.
        assert_eq!(person_index(&key), 5);
        let used: std::collections::HashSet<usize> = (0..200)
            .map(|i| person_index(&format!("user{i}@example.com")))
            .collect();
        assert_eq!(used.len(), 24);
    }

    #[test]
    fn initials_of_names() {
        assert_eq!(initials("Jane Doe"), "JD");
        assert_eq!(initials("ada b lovelace"), "AL");
        assert_eq!(initials("grok"), "G");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn formats_compactly() {
        assert_eq!(fmt_tokens(0), "0 tok");
        assert_eq!(fmt_tokens(950), "950 tok");
        assert_eq!(fmt_tokens(12_345), "12.3k tok");
        assert_eq!(fmt_tokens(1_234_567), "1.2M tok");
    }
}
