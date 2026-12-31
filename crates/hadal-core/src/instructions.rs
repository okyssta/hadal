//! Instructions a project keeps for coding agents, in `AGENTS.md`.

use std::path::{Path, PathBuf};

/// Read in this order; the first one present in a directory is used.
const NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// Bytes of one file that go into the system prompt.
const MAX_BYTES: usize = 24_000;

/// Instruction files that apply to `workspace`: its own, and those of the
/// directories above it up to the top of its repository. Outermost first, so
/// the closest has the last word.
pub fn find(workspace: &Path) -> Vec<PathBuf> {
    let Ok(workspace) = workspace.canonicalize() else {
        return Vec::new();
    };
    let top = workspace
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(&workspace)
        .to_path_buf();
    let mut found: Vec<PathBuf> = workspace
        .ancestors()
        .take_while(|dir| dir.starts_with(&top))
        .filter_map(|dir| NAMES.iter().map(|n| dir.join(n)).find(|f| f.is_file()))
        // A link must not bring a file from elsewhere into the prompt.
        .filter(|file| file.canonicalize().is_ok_and(|real| real.starts_with(&top)))
        .collect();
    found.reverse();
    found
}

/// The files' text as a section of the system prompt; empty without any.
pub fn prompt(workspace: &Path) -> String {
    let mut out = String::new();
    for file in find(workspace) {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(
                "\n\nProject instructions, written by the project for work in it. \
                 What the user says comes first; where two files differ, the later one counts.",
            );
        }
        let kept = &text[..text.floor_char_boundary(MAX_BYTES)];
        let cut = if kept.len() < text.len() {
            "\n… (cut here; read the file for the rest)"
        } else {
            ""
        };
        let name = file.display().to_string();
        let name = name.strip_prefix(r"\\?\").unwrap_or(&name);
        out.push_str(&format!("\n\n--- {name} ---\n{kept}{cut}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_projects_instructions_are_read_from_its_top_down() {
        let tmp = std::env::temp_dir().join(format!("hadal-test-{}", uuid::Uuid::new_v4()));
        let inner = tmp.join("repo/crate");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::create_dir_all(tmp.join("repo/.git")).unwrap();
        std::fs::write(tmp.join("AGENTS.md"), "above the repository").unwrap();
        assert_eq!(prompt(&inner), "");
        std::fs::write(tmp.join("repo/AGENTS.md"), "use tabs").unwrap();
        std::fs::write(tmp.join("repo/CLAUDE.md"), "not read beside AGENTS").unwrap();
        std::fs::write(inner.join("CLAUDE.md"), "é".repeat(MAX_BYTES)).unwrap();
        let text = prompt(&inner);
        assert!(text.find("use tabs") < text.find("éé"), "{text}");
        assert!(text.contains("cut here"));
        assert!(!text.contains("above the repository") && !text.contains("not read"));
        assert!(text.len() < MAX_BYTES + 1000);
        std::fs::remove_dir_all(tmp).ok();
    }

    #[test]
    fn a_linked_file_from_elsewhere_is_not_read() {
        let tmp = std::env::temp_dir().join(format!("hadal-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("ws")).unwrap();
        std::fs::write(tmp.join("secret"), "topsecret").unwrap();
        let link = tmp.join("ws/AGENTS.md");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(tmp.join("secret"), &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(tmp.join("secret"), &link);
        if made.is_err() {
            eprintln!("symlinks unavailable; skipping");
        } else {
            assert_eq!(prompt(&tmp.join("ws")), "");
        }
        std::fs::remove_dir_all(tmp).ok();
    }
}
