use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::error::Result;
use crate::model::ToolSpec;

use super::fs::resolve_path;
use super::{Tool, ToolCtx, ToolOutput};

pub struct ShellTool;

#[async_trait]
impl Tool for ShellTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell".into(),
            description: "Run a shell command (sh -c) in the workspace. Returns exit code, stdout and stderr. Long output is truncated.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "cwd": {"type": "string", "description": "Optional working directory inside the workspace"},
                    "timeout_secs": {"type": "integer", "description": "Default 120, max 600"}
                },
                "required": ["command"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    fn is_mutating_call(&self, args: &Value) -> bool {
        !is_read_only(args["command"].as_str().unwrap_or_default())
    }
    fn needs_approval(&self, ctx: &ToolCtx, args: &Value) -> bool {
        if self.is_mutating_call(args) {
            return true;
        }
        let command = args["command"].as_str().unwrap_or_default();
        match working_dir(ctx, args) {
            Ok(cwd) => !reads_stay_inside(ctx, &cwd, command),
            Err(_) => true,
        }
    }

    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let command = args["command"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        if command.is_empty() {
            return Ok(ToolOutput::err("command is required"));
        }
        for denied in &ctx.denied_commands {
            if !denied.is_empty() && command.contains(denied.as_str()) {
                return Ok(ToolOutput::err(format!(
                    "command refused by policy (matches '{denied}')"
                )));
            }
        }
        let cwd = working_dir(ctx, &args)?;
        let secs = args["timeout_secs"]
            .as_u64()
            .unwrap_or(ctx.command_timeout.as_secs())
            .clamp(1, 600);

        let mut cmd = Command::new(posix_shell());
        cmd.arg("-c")
            .arg(&command)
            .current_dir(&cwd)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);

        let started = std::time::Instant::now();
        let mut child = cmd.spawn().map_err(|e| {
            let hint = if cfg!(windows) {
                " (install Git for Windows, which provides `sh`)"
            } else {
                ""
            };
            crate::error::HadalError::Tool(format!("spawn shell: {e}{hint}"))
        })?;
        // Dropped on a timeout or a stop, taking the command's children with it.
        let mut tree = KillTree(child.id());
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let mut stdout = Reader::start(stdout, ctx.output_cap);
        let mut stderr = Reader::start(stderr, ctx.output_cap);
        let mut text;
        let failed;
        match tokio::time::timeout(Duration::from_secs(secs), child.wait()).await {
            Ok(status) => {
                let status = status?;
                tree.0 = None;
                // A program left in the background keeps the pipes open. Give
                // output that is on its way a moment, then leave it running.
                let ended = tokio::time::timeout(PIPE_GRACE, async {
                    tokio::join!(stdout.ended(), stderr.ended())
                });
                let background = ended.await.is_err();
                failed = !status.success();
                text = format!(
                    "exit_code: {}\nduration_ms: {}\n",
                    status.code().unwrap_or(-1),
                    started.elapsed().as_millis()
                );
                if background {
                    text.push_str(
                        "note: a program it started is still running in the background\n",
                    );
                }
            }
            Err(_) => {
                // What it printed so far usually says why it was slow.
                drop(tree);
                failed = true;
                text = format!(
                    "command timed out after {secs}s and was stopped. For a server or watcher, \
                     start it in the background with its output in a file.\n"
                );
            }
        }
        let (stdout, stderr) = (stdout.text(), stderr.text());
        if !stdout.trim().is_empty() {
            text.push_str("--- stdout ---\n");
            text.push_str(&stdout);
            text.push('\n');
        }
        if !stderr.trim().is_empty() {
            text.push_str("--- stderr ---\n");
            text.push_str(&stderr);
        }
        Ok(ToolOutput {
            content: text,
            is_error: failed,
        })
    }
}

/// The POSIX shell. On Windows it is rarely on `PATH`, but Git ships one.
fn posix_shell() -> &'static Path {
    static SHELL: OnceLock<PathBuf> = OnceLock::new();
    SHELL.get_or_init(|| {
        std::env::var_os("PATH")
            .filter(|_| cfg!(windows))
            .and_then(|path| find_windows_shell(&std::env::split_paths(&path).collect::<Vec<_>>()))
            .unwrap_or_else(|| PathBuf::from("sh"))
    })
}

fn find_windows_shell(path: &[PathBuf]) -> Option<PathBuf> {
    let on_path = path.iter().map(|dir| dir.join("sh.exe"));
    // `git.exe` sits in `<Git>\cmd` or `<Git>\bin`; the shell is `<Git>\bin\sh.exe`.
    let beside_git = path
        .iter()
        .filter(|dir| dir.join("git.exe").is_file())
        .filter_map(|dir| Some(dir.parent()?.join("bin").join("sh.exe")));
    on_path.chain(beside_git).find(|shell| shell.is_file())
}

/// Kills a process and everything it started, unless disarmed. Killing only the
/// shell leaves its children running and holding the output pipes.
struct KillTree(Option<u32>);

impl Drop for KillTree {
    fn drop(&mut self) {
        let Some(pid) = self.0.take() else {
            return;
        };
        let mut kill = if cfg!(windows) {
            let mut kill = std::process::Command::new("taskkill");
            kill.args(["/T", "/F", "/PID", &pid.to_string()]);
            kill
        } else {
            // A negative pid is the process group, which the shell leads.
            let mut kill = std::process::Command::new("kill");
            kill.args(["-KILL", "--", &format!("-{pid}")]);
            kill
        };
        let _ = kill.stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// How long output may still arrive after the shell itself has ended.
const PIPE_GRACE: Duration = Duration::from_millis(500);

/// Reads a stream to its end in the background, so a program that outlives the
/// command never finds its output closed.
struct Reader {
    seen: Arc<Mutex<Capped>>,
    task: tokio::task::JoinHandle<()>,
}

impl Reader {
    fn start(mut from: impl AsyncRead + Unpin + Send + 'static, cap: usize) -> Self {
        let seen = Arc::new(Mutex::new(Capped::new(cap)));
        let sink = seen.clone();
        let task = tokio::spawn(async move {
            let mut chunk = [0u8; 8192];
            while let Ok(n @ 1..) = from.read(&mut chunk).await {
                sink.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .add(&chunk[..n]);
            }
        });
        Self { seen, task }
    }

    async fn ended(&mut self) {
        let _ = (&mut self.task).await;
    }

    /// Everything read so far.
    fn text(&self) -> String {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).text()
    }
}

/// The first and last `cap / 2` bytes of a stream, so that a command like `yes`
/// cannot exhaust memory.
struct Capped {
    half: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    omitted: usize,
}

impl Capped {
    fn new(cap: usize) -> Self {
        Self {
            half: cap / 2,
            head: Vec::new(),
            tail: VecDeque::new(),
            omitted: 0,
        }
    }

    fn add(&mut self, bytes: &[u8]) {
        let into_head = bytes.len().min(self.half.saturating_sub(self.head.len()));
        self.head.extend_from_slice(&bytes[..into_head]);
        self.tail.extend(&bytes[into_head..]);
        let excess = self.tail.len().saturating_sub(self.half);
        self.tail.drain(..excess);
        self.omitted += excess;
    }

    fn text(&self) -> String {
        let mut out = self.head.clone();
        if self.omitted > 0 {
            let note = format!("\n… [{} bytes omitted] …\n", self.omitted);
            out.extend_from_slice(note.as_bytes());
        }
        out.extend(&self.tail);
        String::from_utf8_lossy(&out).into_owned()
    }
}

fn working_dir(ctx: &ToolCtx, args: &Value) -> Result<PathBuf> {
    match args["cwd"].as_str() {
        Some(p) if !p.is_empty() => resolve_path(ctx, p),
        _ => Ok(ctx.workspace.clone()),
    }
}

/// Whether a read-only command, run in `cwd`, only reads inside the workspace
/// or an allowed root.
fn reads_stay_inside(ctx: &ToolCtx, cwd: &Path, command: &str) -> bool {
    let Some(words) = split_words(command.trim()) else {
        return false;
    };
    let Some((prog, args)) = words.split_first() else {
        return false;
    };
    // git searches upwards for its repository, which may start above the workspace.
    if prog.text == "git"
        && cwd
            .ancestors()
            .find(|dir| dir.join(".git").exists())
            .is_some_and(|repo| !inside(ctx, repo))
    {
        return false;
    }
    args.iter().all(|word| {
        let arg = word.text.as_str();
        if arg.starts_with('-') {
            // A path glued to a flag, as in `-f/etc/x`, cannot be picked apart.
            !arg.contains(['/', '\\', '~'])
                && arg
                    .split_once('=')
                    .is_none_or(|(_, value)| path_inside(ctx, cwd, value))
        } else if word.expands {
            glob_inside(ctx, cwd, arg)
        } else {
            path_inside(ctx, cwd, arg)
        }
    })
}

fn inside(ctx: &ToolCtx, path: &Path) -> bool {
    resolve_path(ctx, &path.to_string_lossy()).is_ok()
}

/// A path that does not exist reveals nothing, so a search pattern such as
/// `\bfn` passes.
fn path_inside(ctx: &ToolCtx, cwd: &Path, arg: &str) -> bool {
    // Git's `sh` on Windows reads `/...` from its own tree, which cannot be
    // checked from here.
    if arg.starts_with('~') || (cfg!(windows) && arg.starts_with('/')) {
        return false;
    }
    let path = Path::new(arg);
    // A symlink is followed before `..` applies, so `..` cannot be checked by name.
    if path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    let path = cwd.join(path);
    !path.exists() || inside(ctx, &path)
}

/// Whether an unquoted glob can only match files inside the sandbox.
fn glob_inside(ctx: &ToolCtx, cwd: &Path, arg: &str) -> bool {
    let (dir, name) = arg.rsplit_once('/').unwrap_or((".", arg));
    let dir = if dir.is_empty() { "/" } else { dir };
    // Braces can spell any path, `.*` can match `..`, and a glob in a directory
    // name cannot be followed here.
    if arg.contains('{')
        || name.starts_with('.')
        || dir.contains(['*', '?', '['])
        || !path_inside(ctx, cwd, dir)
    {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(cwd.join(dir)) else {
        return true;
    };
    entries
        .flatten()
        .all(|e| !e.file_type().is_ok_and(|t| t.is_symlink()) || inside(ctx, &e.path()))
}

/// Conservative allowlist: a command is read-only only if it is a single,
/// unpiped invocation of a known program, named without a path, with no
/// argument that makes that program write or run something else. Read-only
/// commands run without approval, so anything uncertain returns false.
pub fn is_read_only(command: &str) -> bool {
    let c = command.trim();
    if c.contains([';', '&', '|', '>', '<', '`', '$', '\n']) {
        return false;
    }
    let Some(words) = split_words(c) else {
        return false;
    };
    let Some((prog, rest)) = words.split_first() else {
        return false;
    };
    let args: Vec<&str> = rest.iter().map(|w| w.text.as_str()).collect();
    // For programs whose flags matter, an unquoted glob or brace is refused:
    // the shell could expand it into a flag that was never checked.
    let literal = !rest.iter().any(|w| w.expands);
    let short_flag = |a: &str, letters: &[char]| {
        a.starts_with('-') && !a.starts_with("--") && a.contains(letters)
    };
    // `env` and `printenv` are left out: they print every key in the environment.
    match prog.text.as_str() {
        "ls" | "cat" | "head" | "tail" | "wc" | "pwd" | "echo" | "which" | "stat" | "du" | "df"
        | "uname" | "whoami" | "id" | "uptime" | "free" | "lscpu" => true,
        // `-R` follows symlinks met while recursing, which may lead anywhere.
        "grep" => !args
            .iter()
            .any(|a| short_flag(a, &['R']) || a.starts_with("--der")),
        // jq's `env` builtin prints the environment.
        "jq" => !args.iter().any(|a| a.contains("env")),
        // BSD-style `e`, and `-E` on macOS, print each process's environment.
        "ps" => !args.iter().any(|a| {
            short_flag(a, &['E'])
                || (a.chars().all(|c| c.is_ascii_alphabetic()) && a.contains(['e', 'E']))
        }),
        // A bare operand or `-s` sets the system clock.
        "date" => {
            literal
                && args
                    .iter()
                    .all(|a| a.starts_with('+') || matches!(*a, "-u" | "--utc" | "-R" | "-I"))
        }
        "find" => {
            literal
                && !args.iter().any(|a| {
                    matches!(
                        *a,
                        "-delete"
                            | "-exec"
                            | "-execdir"
                            | "-ok"
                            | "-okdir"
                            | "-fls"
                            | "-fprint"
                            | "-fprint0"
                            | "-fprintf"
                    )
                })
        }
        "rg" => {
            literal
                && !args.iter().any(|a| {
                    short_flag(a, &['L'])
                        || ["--follow", "--pre", "--hostname-bin"]
                            .iter()
                            .any(|p| a.starts_with(p))
                })
        }
        // `-o` writes a file; `-R` writes one into each directory.
        "tree" => literal && !args.iter().any(|a| short_flag(a, &['o', 'R'])),
        // `-C` compiles a magic database to disk.
        "file" => {
            literal
                && !args
                    .iter()
                    .any(|a| short_flag(a, &['C']) || a.starts_with("--co"))
        }
        "git" => literal && git_is_read_only(&args),
        _ => false,
    }
}

fn git_is_read_only(args: &[&str]) -> bool {
    match args.split_first() {
        Some((&("status" | "rev-parse"), _)) => true,
        // Prefixes, because git accepts abbreviated long options.
        Some((&("diff" | "log" | "show"), rest)) => !rest.iter().any(|a| {
            ["--ou", "--ext", "--textc"]
                .iter()
                .any(|p| a.starts_with(p))
        }),
        // A bare name creates a branch, so only listing flags pass.
        Some((&"branch", rest)) => rest.iter().all(|a| {
            matches!(
                *a,
                "-a" | "-r"
                    | "-v"
                    | "-vv"
                    | "-av"
                    | "-avv"
                    | "--all"
                    | "--remotes"
                    | "--verbose"
                    | "--list"
                    | "--show-current"
                    | "--merged"
                    | "--no-merged"
            )
        }),
        Some((&"remote", rest)) => {
            matches!(rest, [] | ["-v" | "--verbose"] | ["get-url", _])
        }
        _ => false,
    }
}

#[derive(Default)]
struct Word {
    text: String,
    /// Holds an unquoted `*`, `?`, `[` or `{`.
    expands: bool,
}

/// Split a command into words the way `sh` does, removing quotes, so that
/// `-de''lete` is checked as `-delete`. None if a quote or escape is unfinished.
fn split_words(command: &str) -> Option<Vec<Word>> {
    let mut words = Vec::new();
    let mut current: Option<Word> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        if c == ' ' || c == '\t' {
            words.extend(current.take());
            continue;
        }
        let word = current.get_or_insert_with(Word::default);
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => word.text.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => {
                        let next = chars.next()?;
                        if !matches!(next, '"' | '\\') {
                            word.text.push('\\');
                        }
                        word.text.push(next);
                    }
                    c => word.text.push(c),
                }
            },
            '\\' => word.text.push(chars.next()?),
            c => {
                word.expands |= matches!(c, '*' | '?' | '[' | '{');
                word.text.push(c);
            }
        }
    }
    words.extend(current);
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_read_only() {
        assert!(is_read_only("ls -la"));
        assert!(is_read_only("git status"));
        assert!(!is_read_only("rm -rf x"));
        assert!(!is_read_only("echo hi > f"));
        assert!(!is_read_only("ls | xargs rm"));
        assert!(!is_read_only("git push"));
    }

    #[test]
    fn commands_that_write_or_run_programs_need_approval() {
        for command in [
            "find . -delete",
            "find . -exec rm {} +",
            "find . -execdir rm {} +",
            "find . -fprint out.txt",
            "find . -de''lete",
            "find . \"-delete\"",
            "find . -del\\ete",
            "find . -{delete,print}",
            "find . *",
            "env rm -rf x",
            "env -i sh script.sh",
            "./ls",
            "/tmp/cat notes",
            "git branch -D main",
            "git branch --del main",
            "git branch new-branch",
            "git remote remove origin",
            "git remote add x https://example.com/x.git",
            "git diff --output=patch.txt",
            "git log --outp=log.txt",
            "git diff --ext-diff",
            "rg --pre=sh pattern",
            "rg --hostname-bin ./x pattern",
            "tree -ao out.txt",
            "tree -R -L 1",
            "file -C -m magic",
            "date -s tomorrow",
            "date 010100002030",
            "cat 'unfinished",
            "env",
            "printenv",
            "printenv OPENAI_API_KEY",
            "jq -n env",
            "ps auxe",
            "ps eww",
            "ps -E",
            "grep -rR key .",
            "rg -L key",
            "rg --follow key",
        ] {
            assert!(!is_read_only(command), "ran without approval: {command}");
        }
    }

    #[test]
    fn everyday_reads_stay_automatic() {
        for command in [
            "find . -name '*.rs' -type f",
            "ls src/*.rs",
            "cat \"my file.txt\"",
            "grep -rn \"fn main\" src",
            "git diff --stat HEAD~1",
            "git log --oneline -5",
            "git branch -a",
            "git remote -v",
            "git remote get-url origin",
            "rg --files",
            "date -u +%Y-%m-%d",
            "tree -L 2",
            "ps aux",
            "ps -ef",
            "jq .name package.json",
        ] {
            assert!(is_read_only(command), "asked for approval: {command}");
        }
    }

    /// `<tmp>/ws` is the workspace; `<tmp>/secret.txt` sits outside it.
    fn sandbox() -> (PathBuf, ToolCtx) {
        let root = std::env::temp_dir().join(format!("hadal-shell-{}", uuid::Uuid::new_v4()));
        let workspace = root.join("ws");
        for dir in [".git", "src"] {
            std::fs::create_dir_all(workspace.join(dir)).unwrap();
        }
        std::fs::write(workspace.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(root.join("secret.txt"), "key").unwrap();
        let ctx = ToolCtx::new(
            workspace,
            Vec::new(),
            64_000,
            std::time::Duration::from_secs(5),
            Vec::new(),
        );
        (root, ctx)
    }

    fn asks(ctx: &ToolCtx, args: serde_json::Value) -> bool {
        ShellTool.needs_approval(ctx, &args)
    }

    #[test]
    fn reads_outside_the_workspace_need_approval() {
        let (root, ctx) = sandbox();
        let outside = root.join("secret.txt").to_string_lossy().replace('\\', "/");
        for command in [
            "cat ../secret.txt".to_string(),
            "cat src/../../secret.txt".to_string(),
            format!("cat {outside}"),
            format!("grep -f{outside} src/main.rs"),
            format!("grep --file={outside} src/main.rs"),
            "cat /etc/passwd".to_string(),
            "cat ~/.hadal/auth.json".to_string(),
            "cat \"~/.hadal/auth.json\"".to_string(),
            "ls ..".to_string(),
            "cat ../*".to_string(),
            "cat .*".to_string(),
            "cat */notes".to_string(),
            "cat {.,}./secret.txt".to_string(),
        ] {
            let args = serde_json::json!({"command": command});
            assert!(asks(&ctx, args), "read without approval: {command}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn reads_inside_the_workspace_stay_automatic() {
        let (root, ctx) = sandbox();
        let here = ctx.workspace.join("src/main.rs");
        let here = here.to_string_lossy().replace('\\', "/");
        let mut commands = vec![
            "ls".to_string(),
            "cat src/main.rs".to_string(),
            "cat src/*.rs".to_string(),
            "wc -l *".to_string(),
            "rg '\\bfn\\b' src".to_string(),
            "find . -name '*.rs'".to_string(),
            "git status".to_string(),
        ];
        // On Windows an absolute path is `C:/...`; on Unix it starts with `/`.
        commands.push(format!("cat {here}"));
        for command in commands {
            let args = serde_json::json!({"command": command});
            assert!(!asks(&ctx, args), "asked for approval: {command}");
        }
        let args = serde_json::json!({"command": "cat main.rs", "cwd": "src"});
        assert!(!asks(&ctx, args));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn git_in_a_repository_above_the_workspace_needs_approval() {
        let (root, ctx) = sandbox();
        std::fs::remove_dir(ctx.workspace.join(".git")).unwrap();
        std::fs::create_dir(root.join(".git")).unwrap();
        let args = serde_json::json!({"command": "git log -p"});
        assert!(asks(&ctx, args));
        std::fs::remove_dir_all(root).ok();
    }

    /// A directory link: a symlink on Unix, a junction on Windows, which unlike
    /// a symlink needs no special privilege.
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([link, target])
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[test]
    fn links_out_of_the_workspace_need_approval() {
        let (root, ctx) = sandbox();
        std::fs::create_dir(root.join("outside")).unwrap();
        link_dir(
            &root.join("outside"),
            &ctx.workspace.join("src").join("out"),
        );
        std::fs::write(root.join("outside/key"), "key").unwrap();
        for command in ["cat src/out/key", "cat src/*", "wc -l src/*", "ls src/out"] {
            let args = serde_json::json!({"command": command});
            assert!(asks(&ctx, args), "read without approval: {command}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn windows_finds_the_shell_git_ships() {
        let (root, _) = sandbox();
        for dir in ["Git/cmd", "Git/bin"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("Git/cmd/git.exe"), "").unwrap();
        std::fs::write(root.join("Git/bin/sh.exe"), "").unwrap();
        assert_eq!(
            find_windows_shell(&[root.join("Git/cmd")]),
            Some(root.join("Git").join("bin").join("sh.exe"))
        );
        assert_eq!(find_windows_shell(&[root.join("src")]), None);
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_timeout_also_kills_what_the_command_started() {
        let (root, ctx) = sandbox();
        let args = serde_json::json!({
            "command": "echo so far; (sleep 4; echo late > late.txt) & sleep 20",
            "timeout_secs": 1,
        });
        let started = std::time::Instant::now();
        let out = ShellTool.execute(&ctx, args).await.unwrap();
        assert!(out.content.contains("timed out"), "{}", out.content);
        assert!(out.content.contains("so far"), "{}", out.content);
        assert!(started.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!ctx.workspace.join("late.txt").exists(), "child survived");
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_background_program_does_not_hold_up_the_command() {
        let (root, ctx) = sandbox();
        let args = serde_json::json!({
            "command": "(sleep 3; echo noise; echo late > late.txt) & echo launched",
            "timeout_secs": 20,
        });
        let started = std::time::Instant::now();
        let out = ShellTool.execute(&ctx, args).await.unwrap();
        assert!(started.elapsed() < Duration::from_millis(2500));
        assert!(!out.is_error, "{}", out.content);
        assert!(out.content.contains("launched"), "{}", out.content);
        assert!(out.content.contains("still running"), "{}", out.content);
        // It keeps running, and can still write to its output.
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(ctx.workspace.join("late.txt").exists());
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn endless_output_is_bounded_and_keeps_both_ends() {
        let (root, ctx) = sandbox();
        let command = "echo first; yes | head -c 3000000; echo; echo last";
        let out = ShellTool
            .execute(&ctx, serde_json::json!({ "command": command }))
            .await
            .unwrap();
        assert!(out.content.len() < ctx.output_cap + 500);
        for part in ["first", "bytes omitted", "last"] {
            assert!(out.content.contains(part), "missing {part}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn generated_metacharacter_commands_are_never_read_only() {
        use proptest::prelude::*;
        use proptest::test_runner::{Config, TestRunner};

        let strategy = (
            proptest::string::string_regex("[A-Za-z0-9_./ -]{0,32}").unwrap(),
            proptest::sample::select(vec![";", "&", "|", ">", "<", "`", "$", "\n"]),
        )
            .prop_map(|(args, meta)| format!("ls {args}{meta} rm -rf /"));
        let mut runner = TestRunner::new(Config {
            cases: 5_000,
            ..Config::default()
        });
        runner
            .run(&strategy, |command| {
                prop_assert!(
                    !is_read_only(&command),
                    "command classified read-only: {:?}",
                    command
                );
                Ok(())
            })
            .unwrap();
    }
}
