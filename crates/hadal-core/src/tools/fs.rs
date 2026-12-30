use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::{HadalError, Result};
use crate::model::ToolSpec;

use super::{Tool, ToolCtx, ToolOutput};

/// Resolve a model-supplied path inside the workspace (or an allowed root).
/// Rejects `..` escapes and symlinks that point outside the sandbox.
pub fn resolve_path(ctx: &ToolCtx, input: &str) -> Result<PathBuf> {
    if input.trim().is_empty() {
        return Err(HadalError::Tool("path is required".into()));
    }
    let raw = PathBuf::from(shellexpand(input));
    let candidate = if raw.is_absolute() {
        raw
    } else {
        ctx.workspace.join(raw)
    };
    let normalized = lexical_normalize(&candidate);
    let checked = canonicalize_lenient(&normalized);
    let mut roots: Vec<PathBuf> = vec![canonicalize_lenient(&ctx.workspace)];
    roots.extend(ctx.allowed_roots.iter().map(|p| canonicalize_lenient(p)));
    if roots.iter().any(|r| checked.starts_with(r)) {
        Ok(checked)
    } else {
        Err(HadalError::Tool(format!(
            "path '{}' is outside the workspace",
            input
        )))
    }
}

fn shellexpand(input: &str) -> String {
    if let Some(rest) = input.strip_prefix("~/") {
        // Windows outside Git Bash has no HOME.
        format!(
            "{}/{}",
            std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_else(|_| ".".into()),
            rest
        )
    } else {
        input.to_string()
    }
}

fn lexical_normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Canonicalize the longest existing prefix so symlinked roots still compare.
pub fn canonicalize_lenient(p: &Path) -> PathBuf {
    let mut existing = p.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if existing.exists() {
            break;
        }
        match existing.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                existing.pop();
            }
            None => return p.to_path_buf(),
        }
    }
    let mut base = std::fs::canonicalize(&existing).unwrap_or(existing);
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    base
}

/// Models write `\n`, and `read_file` hides the `\r` of a Windows checkout, so
/// an edit has to take on the line endings of the file it changes.
fn match_endings(text: &str, old: &str, new: &str) -> (String, String) {
    if !text.contains("\r\n") {
        return (old.into(), new.into());
    }
    let crlf = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
    let old = if text.contains(old) {
        old.into()
    } else {
        crlf(old)
    };
    (old, crlf(new))
}

/// A path as people write it: Windows canonical paths start with `\\?\`.
fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
        _ => text,
    }
}

pub struct ReadFile;

#[async_trait]
impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description:
                "Read a UTF-8 text file. Returns numbered lines. Use offset/limit for large files."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Workspace-relative or absolute path inside the workspace"},
                    "offset": {"type": "integer", "description": "1-indexed first line", "default": 1},
                    "limit": {"type": "integer", "description": "Max lines (default 2000)", "default": 2000}
                },
                "required": ["path"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let path = resolve_path(ctx, args["path"].as_str().unwrap_or_default())?;
        let offset = args["offset"].as_u64().unwrap_or(1).max(1) as usize;
        let limit = args["limit"].as_u64().unwrap_or(2000).clamp(1, 5000) as usize;
        let meta = tokio::fs::metadata(&path).await?;
        if meta.len() > 8 * 1024 * 1024 {
            return Ok(ToolOutput::err(
                "file is larger than 8 MiB; use search_files or a shell command",
            ));
        }
        let text = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| HadalError::Tool(format!("read {}: {e}", shown(&path))))?;
        let total = text.lines().count();
        let body: Vec<String> = text
            .lines()
            .skip(offset - 1)
            .take(limit)
            .enumerate()
            .map(|(i, l)| format!("{:>6}|{}", offset + i, l))
            .collect();
        let mut out = body.join("\n");
        if offset + limit <= total {
            out.push_str(&format!(
                "\n… {} more lines (call read_file with offset={})",
                total - (offset - 1 + limit),
                offset + limit
            ));
        }
        Ok(ToolOutput::ok(out))
    }
}

pub struct WriteFile;

#[async_trait]
impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".into(),
            description: "Create or overwrite a text file inside the workspace. Parent directories are created.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                },
                "required": ["path", "content"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let path = resolve_path(ctx, args["path"].as_str().unwrap_or_default())?;
        let content = args["content"].as_str().unwrap_or_default();
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&path, content).await?;
        Ok(ToolOutput::ok(format!(
            "wrote {} bytes to {}",
            content.len(),
            shown(&path)
        )))
    }
}

pub struct EditFile;

#[async_trait]
impl Tool for EditFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit_file".into(),
            description: "Replace exact text in an existing UTF-8 file. Fails if old_text is missing or matches more than once unless replace_all is true.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Workspace-relative or absolute path inside the workspace"},
                    "old_text": {"type": "string", "description": "Exact text to replace, including indentation"},
                    "new_text": {"type": "string", "description": "Replacement text"},
                    "replace_all": {"type": "boolean", "default": false}
                },
                "required": ["path", "old_text", "new_text"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let path = resolve_path(ctx, args["path"].as_str().unwrap_or_default())?;
        let old = args["old_text"].as_str().unwrap_or_default();
        let new = args["new_text"].as_str().unwrap_or_default();
        let replace_all = args["replace_all"].as_bool().unwrap_or(false);
        if old.is_empty() {
            return Ok(ToolOutput::err("old_text must not be empty"));
        }
        let text = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| HadalError::Tool(format!("read {}: {e}", shown(&path))))?;
        let (old, new) = match_endings(&text, old, new);
        let (old, new) = (old.as_str(), new.as_str());
        let matches = text.matches(old).count();
        if matches == 0 {
            return Ok(ToolOutput::err(format!(
                "old_text not found in {}",
                shown(&path)
            )));
        }
        if matches > 1 && !replace_all {
            return Ok(ToolOutput::err(format!(
                "old_text matches {matches} times in {}; add surrounding context or set replace_all",
                shown(&path)
            )));
        }
        let updated = if replace_all {
            text.replace(old, new)
        } else {
            text.replacen(old, new, 1)
        };
        if updated.len() > 8 * 1024 * 1024 {
            return Ok(ToolOutput::err("edited file would exceed 8 MiB"));
        }
        tokio::fs::write(&path, &updated).await?;
        Ok(ToolOutput::ok(format!(
            "replaced {matches} occurrence{} in {} ({} -> {} bytes)",
            if matches == 1 { "" } else { "s" },
            shown(&path),
            text.len(),
            updated.len()
        )))
    }
}

pub struct ApplyPatch;

#[async_trait]
impl Tool for ApplyPatch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "apply_patch".into(),
            description: "Apply multiple exact-text edits to one file atomically. If any edit is missing or ambiguous, nothing is written.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Workspace-relative or absolute path inside the workspace"},
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 50,
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_text": {"type": "string"},
                                "new_text": {"type": "string"},
                                "replace_all": {"type": "boolean", "default": false}
                            },
                            "required": ["old_text", "new_text"]
                        }
                    }
                },
                "required": ["path", "edits"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let path = resolve_path(ctx, args["path"].as_str().unwrap_or_default())?;
        let edits = args["edits"].as_array().cloned().unwrap_or_default();
        if edits.is_empty() || edits.len() > 50 {
            return Ok(ToolOutput::err(
                "edits must contain between 1 and 50 entries",
            ));
        }
        let original = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| HadalError::Tool(format!("read {}: {e}", shown(&path))))?;
        let mut updated = original.clone();
        for (index, edit) in edits.iter().enumerate() {
            let old = edit["old_text"].as_str().unwrap_or_default();
            let new = edit["new_text"].as_str().unwrap_or_default();
            let replace_all = edit["replace_all"].as_bool().unwrap_or(false);
            if old.is_empty() {
                return Ok(ToolOutput::err(format!(
                    "edit {index}: old_text must not be empty"
                )));
            }
            let (old, new) = match_endings(&updated, old, new);
            let (old, new) = (old.as_str(), new.as_str());
            let matches = updated.matches(old).count();
            if matches == 0 {
                return Ok(ToolOutput::err(format!(
                    "edit {index}: old_text not found; no changes written"
                )));
            }
            if matches > 1 && !replace_all {
                return Ok(ToolOutput::err(format!(
                    "edit {index}: old_text matches {matches} times; add context or set replace_all; no changes written"
                )));
            }
            updated = if replace_all {
                updated.replace(old, new)
            } else {
                updated.replacen(old, new, 1)
            };
        }
        if updated.len() > 8 * 1024 * 1024 {
            return Ok(ToolOutput::err("patched file would exceed 8 MiB"));
        }
        tokio::fs::write(&path, &updated).await?;
        Ok(ToolOutput::ok(format!(
            "applied {} edit(s) to {} ({} -> {} bytes)",
            edits.len(),
            shown(&path),
            original.len(),
            updated.len()
        )))
    }
}

pub struct ListDir;

#[async_trait]
impl Tool for ListDir {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list_dir".into(),
            description: "List a directory tree up to a given depth. Skips .git, node_modules, target and dist.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "default": "."},
                    "depth": {"type": "integer", "default": 2}
                }
            }),
        }
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let root = resolve_path(ctx, args["path"].as_str().unwrap_or("."))?;
        let depth = args["depth"].as_u64().unwrap_or(2).clamp(1, 5) as usize;
        let cap = ctx.output_cap;
        // Directory walks block, so keep them off the async workers.
        let lines = blocking(move || {
            let mut lines = Vec::new();
            walk(&root, "", depth, &mut lines, &mut 0, cap)?;
            Ok(lines)
        })
        .await?;
        if lines.is_empty() {
            return Ok(ToolOutput::ok("(empty directory)"));
        }
        Ok(ToolOutput::ok(lines.join("\n")))
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| HadalError::Tool(format!("file task: {e}")))?
}

fn walk(
    dir: &Path,
    prefix: &str,
    depth: usize,
    out: &mut Vec<String>,
    bytes: &mut usize,
    cap: usize,
) -> Result<()> {
    if out.len() > 2000 || *bytes > cap {
        return Ok(());
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        if matches!(
            name.as_str(),
            ".git" | "node_modules" | "target" | "dist" | ".next" | "__pycache__"
        ) {
            continue;
        }
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let size = if is_dir {
            String::new()
        } else {
            e.metadata()
                .map(|m| human_size(m.len()))
                .unwrap_or_default()
        };
        out.push(format!(
            "{prefix}{name}{}{}",
            if is_dir { "/" } else { "" },
            if size.is_empty() {
                String::new()
            } else {
                format!("  ({size})")
            }
        ));
        *bytes += out.last().map_or(0, |line| line.len() + 1);
        if *bytes > cap {
            out.push("… output truncated".into());
            return Ok(());
        }
        if is_dir && depth > 1 {
            let prefix = format!("{prefix}{name}/");
            walk(&e.path(), &prefix, depth - 1, out, bytes, cap)?;
        }
    }
    Ok(())
}

fn human_size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KiB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", n as f64 / (1024.0 * 1024.0))
    }
}

pub struct SearchFiles;

#[async_trait]
impl Tool for SearchFiles {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "search_files".into(),
            description: "Search file contents and names under a directory, ignoring case. Returns path:line: text. Give only glob to list files. Files git ignores are skipped.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Plain text, or a pattern when regex is true"},
                    "regex": {"type": "boolean", "default": false},
                    "glob": {"type": "string", "description": "Only these files, e.g. *.rs or src/**/*.{ts,tsx}"},
                    "path": {"type": "string", "default": "."},
                    "max_results": {"type": "integer", "default": 60},
                    "include_ignored": {"type": "boolean", "default": false, "description": "Also search files git ignores"}
                }
            }),
        }
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let text = |key: &str| args[key].as_str().unwrap_or_default().to_string();
        let flag = |key: &str| args[key].as_bool().unwrap_or(false);
        let (query, glob) = (text("query"), text("glob"));
        if query.is_empty() && glob.is_empty() {
            return Ok(ToolOutput::err("give a query, a glob, or both"));
        }
        if !query.is_empty() && query.len() < 2 {
            return Ok(ToolOutput::err("query must be at least 2 characters"));
        }
        let wanted = match Wanted::new(&query, flag("regex")) {
            Ok(wanted) => wanted,
            Err(e) => return Ok(ToolOutput::err(format!("invalid regex: {e}"))),
        };
        let root = resolve_path(ctx, args["path"].as_str().unwrap_or("."))?;
        let files = match files(&root, &glob, flag("include_ignored")) {
            Ok(files) => files,
            Err(e) => return Ok(ToolOutput::err(format!("invalid glob: {e}"))),
        };
        let max = args["max_results"].as_u64().unwrap_or(60).clamp(1, 200) as usize;
        let base = std::fs::canonicalize(&ctx.workspace).unwrap_or_else(|_| ctx.workspace.clone());
        // Stopping the turn drops this future, which ends the search.
        let stop = StopOnDrop::default();
        let stopped = stop.0.clone();
        let deadline = Instant::now() + SEARCH_TIME;
        let (mut hits, finished) = blocking(move || {
            // One more than asked for, to know whether there are more.
            Ok(search(files, &base, &wanted, max + 1, deadline, &stopped))
        })
        .await?;
        if hits.is_empty() && finished {
            let mut none = match (query.as_str(), glob.as_str()) {
                ("", glob) => format!("no files match '{glob}'"),
                (query, "") => format!("no matches for '{query}'"),
                (query, glob) => format!("no matches for '{query}' in files matching '{glob}'"),
            };
            if !flag("regex") && query.contains(['*', '\\', '|', '^', '$']) {
                none.push_str(
                    " (query was taken as plain text; set regex to true for a pattern, or use glob for file names)",
                );
            }
            return Ok(ToolOutput::ok(none));
        }
        if hits.len() > max {
            hits.truncate(max);
            hits.push(format!(
                "… more than {max} results; narrow the search or raise max_results"
            ));
        }
        if !finished {
            hits.push(format!(
                "… stopped after {} s before every file was searched; give a narrower path",
                SEARCH_TIME.as_secs()
            ));
        }
        Ok(ToolOutput::ok(hits.join("\n")))
    }
}

/// How long one search may take.
const SEARCH_TIME: Duration = Duration::from_secs(30);
/// Files searched at a time. Small enough to stop soon after enough matches.
const SEARCH_BATCH: usize = 256;
/// Bytes shown of a matching line: a minified file is one enormous line.
const SEARCH_LINE: usize = 300;

#[derive(Default)]
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// What a search looks for.
enum Wanted {
    /// Every file, by name.
    Files,
    /// Lower-case text, in names and lines.
    Text(String),
    /// A pattern, in lines.
    Regex(regex::Regex),
}

impl Wanted {
    fn new(query: &str, regex: bool) -> std::result::Result<Self, regex::Error> {
        Ok(match (query, regex) {
            ("", _) => Self::Files,
            (_, false) => Self::Text(query.to_lowercase()),
            (_, true) => Self::Regex(
                regex::RegexBuilder::new(query)
                    .case_insensitive(true)
                    // So that `^` and `$` hold for a line within a whole file.
                    .multi_line(true)
                    .build()?,
            ),
        })
    }

    /// Whether a file could have a matching line. Few files match, so this
    /// rules the others out before they are split into lines.
    fn may_be_in(&self, bytes: &[u8]) -> bool {
        match self {
            Self::Text(text) if text.is_ascii() => contains_ignoring_case(bytes, text.as_bytes()),
            _ => true,
        }
    }

    /// About where a line matches.
    fn find(&self, line: &str) -> Option<usize> {
        match self {
            Self::Files => None,
            Self::Text(text) => line.to_lowercase().find(text),
            Self::Regex(regex) => regex.find(line).map(|m| m.start()),
        }
    }
}

/// Nothing for an entry that is left out, so that a walk without a single
/// match can still be stopped.
type FileIter = Box<dyn Iterator<Item = Option<ignore::DirEntry>> + Send>;

/// Every file and link below a directory in name order, without build output
/// and, unless asked for, what git ignores.
fn files(root: &Path, glob: &str, ignored: bool) -> std::result::Result<FileIter, ignore::Error> {
    let only = if glob.is_empty() {
        None
    } else {
        let mut only = ignore::overrides::OverrideBuilder::new(root);
        only.case_insensitive(true)?.add(glob)?;
        Some(only.build()?)
    };
    let walk = ignore::WalkBuilder::new(root)
        .standard_filters(!ignored)
        .hidden(false)
        // Another tool's file; looking for it in every directory takes time.
        .ignore(false)
        .require_git(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| {
            e.depth() == 0
                || !matches!(
                    e.file_name().to_string_lossy().as_ref(),
                    ".git" | "node_modules" | "target" | "dist" | ".next" | "__pycache__"
                )
        })
        .build();
    Ok(Box::new(walk.map(move |e| {
        e.ok().filter(|e| {
            e.file_type().is_some_and(|t| !t.is_dir())
                && only
                    .as_ref()
                    .is_none_or(|only| only.matched(e.path(), false).is_whitelist())
        })
    })))
}

/// Up to `max` matches in file order, and whether every file was looked at (or
/// enough matches found) before `deadline`.
fn search(
    files: FileIter,
    base: &Path,
    wanted: &Wanted,
    max: usize,
    deadline: Instant,
    stop: &AtomicBool,
) -> (Vec<String>, bool) {
    let expired = || stop.load(Ordering::Relaxed) || Instant::now() >= deadline;
    let over = AtomicBool::new(false);
    // Finding the files takes about as long as reading them: do both at once.
    let (send, found) = std::sync::mpsc::sync_channel(4 * SEARCH_BATCH);
    std::thread::scope(|scope| {
        let (over, expired) = (&over, &expired);
        scope.spawn(move || {
            for file in files {
                if over.load(Ordering::Relaxed) || expired() {
                    break;
                }
                if file.is_some_and(|file| send.send(file).is_err()) {
                    break;
                }
            }
        });
        let result = search_found(found, base, wanted, max, expired);
        over.store(true, Ordering::Relaxed);
        result
    })
}

fn search_found(
    files: std::sync::mpsc::Receiver<ignore::DirEntry>,
    base: &Path,
    wanted: &Wanted,
    max: usize,
    expired: &(impl Fn() -> bool + Sync),
) -> (Vec<String>, bool) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let mut hits = Vec::new();
    loop {
        let batch: Vec<_> = files.iter().take(SEARCH_BATCH).collect();
        if batch.is_empty() {
            return (hits, !expired());
        }
        // Most of the time goes into opening files, so share that out.
        let next = AtomicUsize::new(0);
        let work = || {
            let mut found = Vec::new();
            while !expired() {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(entry) = batch.get(i) else { break };
                let lines = search_file(entry, base, wanted, max);
                if !lines.is_empty() {
                    found.push((i, lines));
                }
            }
            found
        };
        let mut found = std::thread::scope(|scope| {
            let others: Vec<_> = (1..threads.min(batch.len()))
                .map(|_| scope.spawn(work))
                .collect();
            let mut found = work();
            for other in others {
                found.extend(other.join().unwrap_or_default());
            }
            found
        });
        found.sort_by_key(|(i, _)| *i);
        hits.extend(found.into_iter().flat_map(|(_, lines)| lines));
        if hits.len() >= max {
            hits.truncate(max);
            return (hits, true);
        }
        if expired() {
            return (hits, false);
        }
    }
}

/// A path as the model should write it: relative to the workspace when inside.
fn brief(path: &Path, base: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(inside) if cfg!(windows) => inside.display().to_string().replace('\\', "/"),
        Ok(inside) => inside.display().to_string(),
        Err(_) => shown(path),
    }
}

/// Matches in one file's name and lines.
fn search_file(entry: &ignore::DirEntry, base: &Path, wanted: &Wanted, max: usize) -> Vec<String> {
    let path = brief(entry.path(), base);
    let mut out = Vec::new();
    match wanted {
        Wanted::Files => return vec![path],
        Wanted::Text(text) => {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.contains(text) {
                out.push(format!("{path}  (name match)"));
            }
        }
        Wanted::Regex(_) => {}
    }
    // A linked file may sit outside the workspace, so its content is not read.
    if entry.path_is_symlink() {
        return out;
    }
    if !entry.metadata().is_ok_and(|m| m.len() <= 2 * 1024 * 1024) {
        return out;
    }
    let Ok(bytes) = std::fs::read(entry.path()) else {
        return out;
    };
    if !wanted.may_be_in(&bytes) {
        return out;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return out;
    };
    if matches!(wanted, Wanted::Regex(regex) if !regex.is_match(text)) {
        return out;
    }
    for (i, line) in text.lines().enumerate() {
        if out.len() >= max {
            break;
        }
        if let Some(at) = wanted.find(line) {
            out.push(format!("{path}:{}: {}", i + 1, excerpt(line, at)));
        }
    }
    out
}

/// A line, or the part of a very long one around byte `at`.
fn excerpt(line: &str, at: usize) -> String {
    if line.len() <= SEARCH_LINE {
        return line.trim().to_string();
    }
    let start = line.floor_char_boundary(at.saturating_sub(SEARCH_LINE / 3));
    let end = line.floor_char_boundary(start + SEARCH_LINE);
    let (before, after) = (
        if start > 0 { "…" } else { "" },
        if end < line.len() { "…" } else { "" },
    );
    format!("{before}{}{after}", line[start..end].trim())
}

/// Whether `text` contains the lower-case ASCII `word` in any case.
fn contains_ignoring_case(text: &[u8], word: &[u8]) -> bool {
    let Some(first) = word.first() else {
        return true;
    };
    let (lower, upper) = (*first, first.to_ascii_uppercase());
    text.windows(word.len())
        .any(|w| (w[0] == lower || w[0] == upper) && w.eq_ignore_ascii_case(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(dir: &Path) -> ToolCtx {
        ToolCtx::new(
            dir.to_path_buf(),
            vec![],
            10_000,
            Duration::from_secs(5),
            vec![],
        )
    }

    #[test]
    fn rejects_escape() {
        let tmp = std::env::temp_dir().join(format!("hadal-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("ws")).unwrap();
        let c = ctx(&tmp.join("ws"));
        assert!(resolve_path(&c, "../etc/passwd").is_err());
        assert!(resolve_path(&c, "/etc/passwd").is_err());
        assert!(resolve_path(&c, "a.txt").is_ok());
        std::fs::remove_dir_all(tmp).ok();
    }

    #[tokio::test]
    async fn edits_apply_to_files_with_windows_line_endings() {
        let tmp = std::env::temp_dir().join(format!("hadal-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("a.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        let edit = json!({"path": "a.txt", "old_text": "one\ntwo", "new_text": "1\n2"});
        let out = EditFile.execute(&ctx(&tmp), edit).await.unwrap();
        assert!(!out.is_error, "{}", out.content);
        let patch = json!({"path": "a.txt", "edits": [{"old_text": "three", "new_text": "3\n4"}]});
        let out = ApplyPatch.execute(&ctx(&tmp), patch).await.unwrap();
        assert!(!out.is_error, "{}", out.content);
        let text = std::fs::read_to_string(tmp.join("a.txt")).unwrap();
        assert_eq!(text, "1\r\n2\r\n3\r\n4\r\n");
        std::fs::remove_dir_all(tmp).ok();
    }

    #[test]
    fn search_finds_the_same_lines_in_order_and_stops_when_told() {
        let tmp = std::env::temp_dir().join(format!("hadal-test-{}", uuid::Uuid::new_v4()));
        // More files than one batch, with a match in the first and last.
        for d in 0..3 {
            let dir = tmp.join(format!("d{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..150 {
                std::fs::write(dir.join(format!("f{f:03}.txt")), "nothing\nhere\n").unwrap();
            }
        }
        std::fs::create_dir_all(tmp.join("target")).unwrap();
        std::fs::write(tmp.join("target/skipped.txt"), "Needle").unwrap();
        std::fs::write(tmp.join("d0/f000.txt"), "x\n  a NEEDLE\nneedle b\n").unwrap();
        std::fs::write(tmp.join("d2/f149.txt"), "Größe\nneedle c").unwrap();
        std::fs::write(tmp.join("d2/needle.bin"), [0xff, 0xfe]).unwrap();
        let go = AtomicBool::new(false);
        let later = Instant::now() + SEARCH_TIME;
        let look = |query: &str, max, until, stop: &AtomicBool| {
            let wanted = Wanted::new(query, false).unwrap();
            search(
                files(&tmp, "", false).unwrap(),
                &tmp,
                &wanted,
                max,
                until,
                stop,
            )
        };
        let run = |query: &str, max| {
            let (hits, finished) = look(query, max, later, &go);
            assert!(finished);
            hits
        };
        let expected = [
            "d0/f000.txt:2: a NEEDLE",
            "d0/f000.txt:3: needle b",
            "d2/f149.txt:2: needle c",
            "d2/needle.bin  (name match)",
        ];
        assert_eq!(run("needle", 200), expected);
        assert_eq!(run("needle", 2), expected[..2]);
        assert_eq!(run("größe", 200), ["d2/f149.txt:1: Größe"]);
        assert!(run("absent", 200).is_empty());

        let (hits, finished) = look("needle", 200, Instant::now(), &go);
        assert!(hits.is_empty() && !finished);
        let stop = StopOnDrop::default();
        let stopped = stop.0.clone();
        drop(stop);
        assert!(!look("needle", 200, later, &stopped).1);
        std::fs::remove_dir_all(tmp).ok();
    }

    #[tokio::test]
    async fn search_takes_patterns_and_leaves_ignored_files_out() {
        let tmp = std::env::temp_dir().join(format!("hadal-test-{}", uuid::Uuid::new_v4()));
        let put = |path: &str, text: &str| {
            let path = tmp.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(".gitignore", "*.log\nout/\n");
        put("run.log", "def ignored():");
        put("out/x.py", "def ignored():");
        put(".github/ci.yml", "run: def");
        put("src/app.py", "def add(a, b):\n    return a\n");
        put("src/app.js", "function add() {}");
        put(
            "src/min.js",
            &format!("{}FIND_ME{}", "x".repeat(5000), "y".repeat(5000)),
        );
        let c = ctx(&tmp);
        let run = async |args: Value| SearchFiles.execute(&c, args).await.unwrap().content;

        let out = run(json!({"query": r"def \w+\(", "regex": true})).await;
        assert_eq!(out, "src/app.py:1: def add(a, b):");
        let out = run(json!({"query": "^    return a$", "regex": true})).await;
        assert_eq!(out, "src/app.py:2: return a");
        assert_eq!(run(json!({"glob": "*.py"})).await, "src/app.py");
        assert_eq!(
            run(json!({"glob": "src/*.{py,js}", "query": "add"}))
                .await
                .lines()
                .count(),
            2
        );
        let out = run(json!({"glob": "*.py", "include_ignored": true})).await;
        assert_eq!(out, "out/x.py\nsrc/app.py");
        assert!(
            run(json!({"query": "def"}))
                .await
                .contains(".github/ci.yml")
        );
        assert!(!run(json!({"query": "def"})).await.contains("ignored"));

        let long = run(json!({"query": "find_me"})).await;
        assert!(long.contains("FIND_ME") && long.len() < 400, "{long}");
        assert!(run(json!({"query": "*.rb"})).await.contains("use glob"));
        let bad = SearchFiles
            .execute(&c, json!({"query": "a(", "regex": true}))
            .await;
        assert!(bad.unwrap().is_error);
        assert!(SearchFiles.execute(&c, json!({})).await.unwrap().is_error);
        let capped = run(json!({"glob": "*", "max_results": 2})).await;
        assert!(
            capped.ends_with("narrow the search or raise max_results"),
            "{capped}"
        );
        std::fs::remove_dir_all(tmp).ok();
    }

    #[tokio::test]
    async fn search_does_not_read_through_links() {
        let tmp = std::env::temp_dir().join(format!("hadal-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("ws")).unwrap();
        std::fs::write(tmp.join("secret.txt"), "topsecret").unwrap();
        let link = tmp.join("ws").join("link.txt");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(tmp.join("secret.txt"), &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(tmp.join("secret.txt"), &link);
        if made.is_err() {
            eprintln!("symlinks unavailable; skipping search link test");
        } else {
            let out = SearchFiles
                .execute(&ctx(&tmp.join("ws")), json!({"query": "topsecret"}))
                .await
                .unwrap();
            assert!(out.content.starts_with("no matches"), "{}", out.content);
        }
        std::fs::remove_dir_all(tmp).ok();
    }

    #[test]
    fn generated_paths_never_escape_the_workspace() {
        use proptest::prelude::*;
        use proptest::test_runner::{Config, TestRunner};

        let tmp = std::env::temp_dir().join(format!("hadal-prop-{}", std::process::id()));
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let c = ctx(&ws);
        let root = canonicalize_lenient(&ws);
        let strategy = proptest::string::string_regex("[A-Za-z0-9_./ -]{0,48}").unwrap();
        let mut runner = TestRunner::new(Config {
            cases: 5_000,
            ..Config::default()
        });
        runner
            .run(&strategy, |input| {
                if let Ok(path) = resolve_path(&c, &input) {
                    prop_assert!(
                        path.starts_with(&root),
                        "input {:?} escaped to {}",
                        input,
                        shown(&path)
                    );
                }
                Ok(())
            })
            .unwrap();
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[tokio::test]
    async fn edit_file_requires_a_unique_match_unless_replace_all() {
        let tmp = std::env::temp_dir().join(format!("hadal-edit-{}", uuid::Uuid::new_v4()));
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let path = ws.join("note.txt");
        std::fs::write(&path, "alpha\nbeta\nalpha\n").unwrap();
        let c = ctx(&ws);
        let ambiguous = EditFile
            .execute(
                &c,
                json!({"path":"note.txt","old_text":"alpha","new_text":"gamma"}),
            )
            .await
            .unwrap();
        assert!(ambiguous.is_error);
        assert!(ambiguous.content.contains("matches 2 times"));
        let edited = EditFile
            .execute(
                &c,
                json!({"path":"note.txt","old_text":"alpha","new_text":"gamma","replace_all":true}),
            )
            .await
            .unwrap();
        assert!(!edited.is_error, "{}", edited.content);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "gamma\nbeta\ngamma\n"
        );
        std::fs::remove_dir_all(tmp).ok();
    }

    #[tokio::test]
    async fn apply_patch_is_atomic_and_sequential() {
        let tmp = std::env::temp_dir().join(format!("hadal-patch-{}", uuid::Uuid::new_v4()));
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let path = ws.join("note.txt");
        std::fs::write(&path, "a b c").unwrap();
        let c = ctx(&ws);

        let failed = ApplyPatch
            .execute(
                &c,
                json!({"path":"note.txt","edits":[
                    {"old_text":"a","new_text":"A"},
                    {"old_text":"absent","new_text":"X"}
                ]}),
            )
            .await
            .unwrap();
        assert!(failed.is_error);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a b c");

        let applied = ApplyPatch
            .execute(
                &c,
                json!({"path":"note.txt","edits":[
                    {"old_text":"a","new_text":"A"},
                    {"old_text":"c","new_text":"C"}
                ]}),
            )
            .await
            .unwrap();
        assert!(!applied.is_error, "{}", applied.content);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "A b C");
        std::fs::remove_dir_all(tmp).ok();
    }

    #[tokio::test]
    async fn edit_file_reports_a_missing_match() {
        let tmp = std::env::temp_dir().join(format!("hadal-edit-miss-{}", uuid::Uuid::new_v4()));
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("note.txt"), "hello").unwrap();
        let c = ctx(&ws);
        let out = EditFile
            .execute(
                &c,
                json!({"path":"note.txt","old_text":"absent","new_text":"x"}),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(out.content.contains("not found"));
        std::fs::remove_dir_all(tmp).ok();
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_files_cannot_escape_the_workspace() {
        let tmp = std::env::temp_dir().join(format!("hadal-link-{}", uuid::Uuid::new_v4()));
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(tmp.join("secret.txt"), "outside").unwrap();
        std::os::unix::fs::symlink(tmp.join("secret.txt"), ws.join("link.txt")).unwrap();
        let c = ctx(&ws);
        assert!(resolve_path(&c, "link.txt").is_err());
        std::fs::remove_dir_all(tmp).ok();
    }
}
