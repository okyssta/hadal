//! What the chat says about the model's work: the line that moves while a turn
//! runs, and the one-line summary its finished steps fold into.

use std::time::Duration;

use super::truncate;

/// How long each picture of the moving bubble stays.
pub(super) const FRAME: Duration = Duration::from_millis(160);
const BUBBLE: [&str; 4] = ["·", "•", "●", "•"];

/// How long a word stays while there is nothing more exact to say.
const WORD_SECS: u64 = 4;
const WORDS: [&str; 16] = [
    "Thinking",
    "Diving",
    "Accumulating",
    "Fathoming",
    "Pondering",
    "Sounding",
    "Drifting",
    "Percolating",
    "Inflating",
    "Plumbing",
    "Mulling",
    "Navigating",
    "Bubbling",
    "Untangling",
    "Submerging",
    "Charting",
];

/// The kinds of entry that fold away under a "work" line.
pub(super) fn is_step(kind: &str) -> bool {
    matches!(kind, "thinking" | "tool" | "tool-result" | "tool-error")
}

pub(super) fn bubble(elapsed: Duration) -> &'static str {
    BUBBLE[(elapsed.as_millis() / FRAME.as_millis()) as usize % BUBBLE.len()]
}

/// A word for a model that is busy; `seed` makes turns start on different ones.
pub(super) fn word(elapsed: Duration, seed: usize) -> &'static str {
    // 7 shares no factor with 16, so every word comes up before one repeats.
    let turn = (elapsed.as_secs() / WORD_SECS) as usize;
    WORDS[(seed % WORDS.len() + turn * 7) % WORDS.len()]
}

pub(super) fn clock(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

struct Verb {
    now: &'static str,
    past: &'static str,
    one: &'static str,
    many: &'static str,
    /// The subject is a path, shown by its last part.
    path: bool,
}

fn verb(tool: &str) -> Verb {
    let (now, past, one, many, path) = match tool {
        "read_file" => ("Reading", "read", "file", "files", true),
        "list_dir" => ("Listing", "listed", "folder", "folders", true),
        "search_files" => (
            "Searching for",
            "searched for",
            "pattern",
            "patterns",
            false,
        ),
        "edit_file" | "write_file" | "apply_patch" => ("Editing", "edited", "file", "files", true),
        "shell" => ("Running", "ran", "command", "commands", false),
        "http_fetch" => ("Fetching", "fetched", "page", "pages", false),
        "web_search" => (
            "Searching the web for",
            "searched the web for",
            "query",
            "queries",
            false,
        ),
        "delegate" => ("Delegating", "delegated", "task", "tasks", false),
        _ => ("Using", "used", "tool", "tools", false),
    };
    Verb {
        now,
        past,
        one,
        many,
        path,
    }
}

fn subject(call: &str) -> &str {
    call.split_once("  ").map_or("", |(_, subject)| subject)
}

/// The part of a tool call's line worth naming, if it has one.
fn target(call: &str, max: usize) -> Option<String> {
    let tool = call.split("  ").next().unwrap_or(call);
    let v = verb(tool);
    if v.past == "used" {
        return Some(truncate(tool, max));
    }
    let subject = subject(call).lines().next().unwrap_or("").trim();
    // Arguments with no obvious subject are shown as JSON in the call itself.
    if subject.is_empty() || subject.starts_with('{') {
        return None;
    }
    let subject = if v.path {
        let parts = subject.trim_end_matches(['/', '\\']);
        parts.rsplit(['/', '\\']).next().unwrap_or(subject)
    } else {
        subject
    };
    Some(truncate(subject, max))
}

/// What a running tool call is doing: "Reading main.rs".
pub(super) fn doing(call: &str) -> String {
    let v = verb(call.split("  ").next().unwrap_or(call));
    match target(call, 60) {
        Some(target) => format!("{} {target}", v.now),
        None => format!("{} a {}", v.now, v.one),
    }
}

/// One line for a run of steps: "Read 3 files, ran cargo test · 1 failed".
pub(super) fn summary<'a>(steps: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    // What was done, in the order it first happened.
    let mut done: Vec<(Verb, Vec<&str>)> = Vec::new();
    let mut failed = 0;
    for (kind, text) in steps {
        match kind {
            "tool" => {
                let v = verb(text.split("  ").next().unwrap_or(text));
                match done.iter_mut().find(|(d, _)| d.past == v.past) {
                    // Editing or reading one file twice is still one file.
                    Some((_, calls))
                        if v.path && calls.iter().any(|c| subject(c) == subject(text)) => {}
                    Some((_, calls)) => calls.push(text),
                    None => done.push((v, vec![text])),
                }
            }
            "tool-error" => failed += 1,
            _ => {}
        }
    }
    if done.is_empty() {
        return "Thought it through".into();
    }
    let parts: Vec<String> = done
        .iter()
        .map(|(v, calls)| {
            let target = match calls[..] {
                [call] => target(call, 48),
                _ => None,
            };
            match (target, calls.len()) {
                (Some(target), _) => format!("{} {target}", v.past),
                (None, 1) => format!("{} 1 {}", v.past, v.one),
                (None, n) => format!("{} {n} {}", v.past, v.many),
            }
        })
        .collect();
    let mut out = parts.join(", ");
    // Every verb starts with a plain letter.
    out[..1].make_ascii_uppercase();
    if failed > 0 {
        out.push_str(&format!(" · {failed} failed"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_fold_into_one_plain_line() {
        let one = [("thinking", "hm"), ("tool", "shell  cargo test")];
        assert_eq!(summary(one.into_iter()), "Ran cargo test");
        let many = [
            ("tool", r"read_file  src\a.rs"),
            ("tool-result", "…"),
            ("tool", "read_file  src/b.rs"),
            ("tool-error", "not found"),
            ("tool", "edit_file  src/a.rs"),
            ("tool", "apply_patch  src/a.rs"),
            ("tool", "shell  cargo test"),
            ("tool", "shell  cargo test"),
            ("tool", "github_list_issues  {\"state\":\"open\"}"),
        ];
        assert_eq!(
            summary(many.into_iter()),
            "Read 2 files, edited a.rs, ran 2 commands, used github_list_issues · 1 failed"
        );
        assert_eq!(
            summary([("thinking", "hm")].into_iter()),
            "Thought it through"
        );
        assert_eq!(
            summary([("tool", "delegate  {\"x\":1}")].into_iter()),
            "Delegated 1 task"
        );
    }

    #[test]
    fn a_running_call_says_what_it_is_doing() {
        assert_eq!(doing("read_file  src/deep/main.rs"), "Reading main.rs");
        assert_eq!(doing("shell  cargo test\necho hi"), "Running cargo test");
        assert_eq!(doing("list_dir  ."), "Listing .");
        assert_eq!(doing("delegate  {\"x\":1}"), "Delegating a task");
        assert_eq!(doing("shell  "), "Running a command");
    }

    #[test]
    fn the_words_and_the_clock_move() {
        let at = Duration::from_secs;
        let seen: std::collections::HashSet<_> = (0..16).map(|n| word(at(n * 4), 3)).collect();
        assert_eq!(seen.len(), WORDS.len(), "every word before any repeats");
        assert_ne!(bubble(Duration::ZERO), bubble(FRAME));
        assert_eq!(clock(at(59)), "59s");
        assert_eq!(clock(at(65)), "1m 05s");
        assert_eq!(clock(at(3720)), "1h 02m");
    }
}
