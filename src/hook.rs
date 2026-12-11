//! `docsys hook <event>` — the agent-hook logic, in the binary.
//!
//! Field lesson, one day long: every hook defect found in the pilot lived in
//! the shell relay — a JSON payload read with `grep`, a heredoc body mistaken
//! for a command, a path quoted by git, a `\t` never opened. The shell cannot
//! be unit-tested and has no JSON parser; the binary has both. So the scripts
//! `docsys agents` installs are one-line relays, and the decisions are made
//! here, where a table of payloads can pin them (D-051).

use crate::gate;
use std::fs;
use std::path::{Path, PathBuf};

// ───────────────────────────── JSON (the subset a hook payload needs)

/// A JSON value, enough to reach a string field inside nested objects.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// `get(&["tool_input", "command"])` — the string at that path, if any.
    pub fn string_at(&self, path: &[&str]) -> Option<&str> {
        let mut cur = self;
        for key in path {
            match cur {
                Json::Obj(fields) => cur = &fields.iter().find(|(k, _)| k == key)?.1,
                _ => return None,
            }
        }
        match cur {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The value as JSON text — two-space indent, one field per line, a
    /// trailing newline: the shape a person reads back in a settings file.
    /// Key order is the value's own (D-086: a merged file keeps its order).
    pub fn render(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0);
        out.push('\n');
        out
    }

    fn write(&self, out: &mut String, depth: usize) {
        let indent = |out: &mut String, d: usize| out.push_str(&"  ".repeat(d));
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Num(n) => out.push_str(n),
            Json::Str(s) => push_json_string(out, s),
            Json::Arr(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    indent(out, depth + 1);
                    item.write(out, depth + 1);
                    if i + 1 < items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                indent(out, depth);
                out.push(']');
            }
            Json::Obj(fields) => {
                if fields.is_empty() {
                    out.push_str("{}");
                    return;
                }
                out.push_str("{\n");
                for (i, (k, v)) in fields.iter().enumerate() {
                    indent(out, depth + 1);
                    push_json_string(out, k);
                    out.push_str(": ");
                    v.write(out, depth + 1);
                    if i + 1 < fields.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                indent(out, depth);
                out.push('}');
            }
        }
    }
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Parse a JSON document. Malformed input is `None` — a hook must never
/// guess what a payload meant.
pub fn parse_json(text: &str) -> Option<Json> {
    let mut p = Parser {
        s: text.as_bytes(),
        i: 0,
    };
    p.ws();
    let v = p.value()?;
    p.ws();
    (p.i == p.s.len()).then_some(v)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, b: u8) -> Option<()> {
        (self.peek() == Some(b)).then(|| self.i += 1)
    }
    fn value(&mut self) -> Option<Json> {
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(Json::Str),
            b't' => self.literal("true", Json::Bool(true)),
            b'f' => self.literal("false", Json::Bool(false)),
            b'n' => self.literal("null", Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }
    fn literal(&mut self, word: &str, v: Json) -> Option<Json> {
        let end = self.i + word.len();
        (self.s.get(self.i..end)? == word.as_bytes()).then(|| {
            self.i = end;
            v
        })
    }
    fn number(&mut self) -> Option<Json> {
        let start = self.i;
        while matches!(
            self.peek(),
            Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        ) {
            self.i += 1;
        }
        let raw = self.s.get(start..self.i)?;
        (self.i > start).then(|| Json::Num(String::from_utf8_lossy(raw).into()))
    }
    fn object(&mut self) -> Option<Json> {
        self.eat(b'{')?;
        let mut fields = Vec::new();
        self.ws();
        if self.eat(b'}').is_some() {
            return Some(Json::Obj(fields));
        }
        loop {
            self.ws();
            let k = self.string()?;
            self.ws();
            self.eat(b':')?;
            self.ws();
            let v = self.value()?;
            fields.push((k, v));
            self.ws();
            if self.eat(b',').is_some() {
                continue;
            }
            self.eat(b'}')?;
            return Some(Json::Obj(fields));
        }
    }
    fn array(&mut self) -> Option<Json> {
        self.eat(b'[')?;
        let mut items = Vec::new();
        self.ws();
        if self.eat(b']').is_some() {
            return Some(Json::Arr(items));
        }
        loop {
            self.ws();
            items.push(self.value()?);
            self.ws();
            if self.eat(b',').is_some() {
                continue;
            }
            self.eat(b']')?;
            return Some(Json::Arr(items));
        }
    }
    fn hex4(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
        let v = u32::from_str_radix(h, 16).ok()?;
        self.i += 4;
        Some(v)
    }
    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let b = self.peek()?;
            self.i += 1;
            match b {
                b'"' => break,
                b'\\' => {
                    let e = self.peek()?;
                    self.i += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let mut cp = self.hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                // surrogate pair
                                self.eat(b'\\')?;
                                self.eat(b'u')?;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return None;
                                }
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                            }
                            let ch = char::from_u32(cp)?;
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                        _ => return None,
                    }
                }
                _ => out.push(b),
            }
        }
        String::from_utf8(out).ok()
    }
}

// ───────────────────────────── the command a Bash call runs

/// The command with every heredoc BODY removed: a rule text or a commit
/// message quoting the words `git commit` is not a command. The heredoc line
/// itself stays — `git commit -F - <<'MSG'` is a commit (D-050).
pub fn command_lines(cmd: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut term: Option<(String, bool)> = None; // (terminator, `<<-` strips tabs)
    for line in cmd.lines() {
        if let Some((t, dash)) = &term {
            let l = if *dash {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if l == t {
                term = None;
            }
            continue;
        }
        out.push(line);
        if let Some(pos) = line.find("<<") {
            let after = &line[pos + 2..];
            let (dash, after) = match after.strip_prefix('-') {
                Some(a) => (true, a),
                None => (false, after),
            };
            let after = after.trim_start_matches([' ', '\t']);
            let after = after.trim_start_matches(['"', '\'']);
            let word: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !word.is_empty() && !word.starts_with(|c: char| c.is_ascii_digit()) {
                term = Some((word, dash));
            }
        }
    }
    out
}

/// Does this Bash call commit? `git commit` on a command line — quoted on a
/// command line still counts (cheap to stop at, one re-run to clear).
pub fn is_git_commit(cmd: &str) -> bool {
    command_lines(cmd).iter().any(|l| l.contains("git commit"))
}

pub fn has_git_add(cmd: &str) -> bool {
    command_lines(cmd).iter().any(|l| l.contains("git add"))
}

/// A word of a shell command line, or the operator that ends a command.
#[derive(Debug, PartialEq, Eq)]
enum Word {
    Text(String),
    End,
}

/// The words of a command line as the shell splits them: quotes removed,
/// a backslash taken as an escape, `;` `&` `|` `(` `)` and a newline outside
/// quotes ending a command. Expansions stay as they are written.
fn shell_words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut open = false;
    let mut chars = text.chars().peekable();
    let flush = |out: &mut Vec<Word>, word: &mut String, open: &mut bool| {
        if *open {
            out.push(Word::Text(std::mem::take(word)));
            *open = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => flush(&mut out, &mut word, &mut open),
            '\n' | ';' | '&' | '|' | '(' | ')' => {
                flush(&mut out, &mut word, &mut open);
                if out.last() != Some(&Word::End) {
                    out.push(Word::End);
                }
            }
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(n) => {
                    word.push(n);
                    open = true;
                }
            },
            '\'' => {
                open = true;
                for n in chars.by_ref() {
                    if n == '\'' {
                        break;
                    }
                    word.push(n);
                }
            }
            '"' => {
                open = true;
                while let Some(n) = chars.next() {
                    match n {
                        '"' => break,
                        '\\' => match chars.peek() {
                            Some(&e @ ('"' | '\\' | '$' | '`')) => {
                                word.push(e);
                                chars.next();
                            }
                            Some('\n') => {
                                chars.next();
                            }
                            _ => word.push('\\'),
                        },
                        n => word.push(n),
                    }
                }
            }
            c => {
                word.push(c);
                open = true;
            }
        }
    }
    flush(&mut out, &mut word, &mut open);
    out
}

/// Where the message of one `git commit` comes from, as git reads it.
#[derive(Debug, Default, PartialEq, Eq)]
struct CommitMessage {
    /// the directory git runs in, against which a relative file is read
    dir: PathBuf,
    /// `-m` / `--message`, each a paragraph
    paragraphs: Vec<String>,
    /// `-F` / `--file`
    file: Option<String>,
    /// `-C` / `-c` / `--reuse-message` / `--reedit-message`
    reuse: Option<String>,
    amend: bool,
}

/// Each `git commit` a command line runs, with the directory it runs in:
/// the session's, moved by a `cd` before it and by `git -C`.
fn commit_calls(cmd: &str, cwd: &Path) -> Vec<CommitMessage> {
    let text = command_lines(cmd).join("\n");
    let words = shell_words(&text);
    let mut calls = Vec::new();
    let mut dir = cwd.to_path_buf();
    for command in words.split(|w| *w == Word::End) {
        let mut ws = command.iter().filter_map(|w| match w {
            Word::Text(t) => Some(t.as_str()),
            Word::End => None,
        });
        let mut first = ws.next();
        // `VAR=value git commit` runs git with that variable
        while first.is_some_and(|w| {
            w.split_once('=').is_some_and(|(k, _)| {
                !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        }) {
            first = ws.next();
        }
        match first {
            Some("cd") => {
                if let Some(to) = ws.next() {
                    dir = dir.join(to);
                }
            }
            Some("git") => {
                let mut at = dir.clone();
                let mut sub = None;
                while let Some(w) = ws.next() {
                    match w {
                        "-C" => {
                            if let Some(p) = ws.next() {
                                at = at.join(p);
                            }
                        }
                        "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                            ws.next();
                        }
                        w if w.starts_with('-') => {}
                        w => {
                            sub = Some(w);
                            break;
                        }
                    }
                }
                if sub == Some("commit") {
                    let args: Vec<&str> = ws.collect();
                    calls.push(commit_message(&args, at));
                }
            }
            _ => {}
        }
    }
    calls
}

/// The message options of `git commit`'s arguments.
fn commit_message(args: &[&str], dir: PathBuf) -> CommitMessage {
    let mut m = CommitMessage {
        dir,
        ..CommitMessage::default()
    };
    let mut i = 0;
    let next = |i: &mut usize| -> Option<String> {
        *i += 1;
        args.get(*i).map(|s| s.to_string())
    };
    while let Some(&a) = args.get(i) {
        if a == "--" {
            break;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (key, value) = match long.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (long, None),
            };
            match key {
                "message" => m.paragraphs.extend(value.or_else(|| next(&mut i))),
                "file" => m.file = value.or_else(|| next(&mut i)),
                "reuse-message" | "reedit-message" => m.reuse = value.or_else(|| next(&mut i)),
                "amend" => m.amend = true,
                "template" | "author" | "date" | "cleanup" | "trailer" | "fixup" | "squash"
                | "pathspec-from-file"
                    if value.is_none() =>
                {
                    next(&mut i);
                }
                _ => {}
            }
        } else if let Some(short) = a.strip_prefix('-').filter(|s| !s.is_empty()) {
            for (at, c) in short.char_indices() {
                if matches!(c, 'm' | 'F' | 'C' | 'c' | 't') {
                    let rest = &short[at + c.len_utf8()..];
                    let value = if rest.is_empty() {
                        next(&mut i)
                    } else {
                        Some(rest.to_string())
                    };
                    match c {
                        'm' => m.paragraphs.extend(value),
                        'F' => m.file = value,
                        'C' | 'c' => m.reuse = value,
                        _ => {}
                    }
                    break;
                }
            }
        }
        i += 1;
    }
    m
}

/// The message a `git commit` will carry, read where git reads it: `-m`,
/// then `-F`, then a reused commit's, then a merge's `MERGE_MSG`, then the
/// amended commit's. `None` when it cannot be read here — `-F -` reads the
/// command's own input — and the command line alone answers (D-146).
fn message_of(repo: &Path, call: &CommitMessage) -> Option<String> {
    if !call.paragraphs.is_empty() {
        return Some(call.paragraphs.join("\n\n"));
    }
    if let Some(file) = &call.file {
        if file == "-" {
            return None;
        }
        return fs::read_to_string(call.dir.join(file)).ok();
    }
    let commit_message = |rev: &str| {
        crate::git::cmd(repo)
            .args(["log", "-1", "--format=%B", rev, "--"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    if let Some(rev) = &call.reuse {
        return commit_message(rev);
    }
    if !gate::merge_heads(repo).is_empty() {
        return git_first(
            repo,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "MERGE_MSG",
            ],
        )
        .and_then(|p| fs::read_to_string(p).ok());
    }
    if call.amend {
        return commit_message("HEAD");
    }
    None
}

/// Does the commit this Bash call makes carry its `Docs:` line? The command
/// line answers for `-m` and a heredoc; a message git reads from a file, a
/// commit or `MERGE_MSG` is read there and decided as the commit-msg half
/// decides (D-125, D-146).
fn documented_commit(repo: &Path, cwd: &Path, cmd: &str) -> bool {
    if cmd.contains(&format!("{}:", crate::journal::DOCS)) {
        return true;
    }
    commit_calls(cmd, cwd).iter().any(|call| {
        message_of(repo, call).is_some_and(|m| gate::documents(&gate::message_text(&m)))
    })
}

// ───────────────────────────── git, read unquoted

fn git_lines(repo: &Path, args: &[&str]) -> Vec<String> {
    crate::git::cmd(repo)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn git_first(repo: &Path, args: &[&str]) -> Option<String> {
    git_lines(repo, args).into_iter().next()
}

/// Paths from `git status --porcelain`: the two status columns dropped, a
/// rename reported by its NEW path.
pub fn porcelain_paths(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| l.len() > 3)
        .map(|l| {
            let p = &l[3..];
            match p.rsplit_once(" -> ") {
                Some((_, new)) => new.to_string(),
                None => p.to_string(),
            }
        })
        .collect()
}

/// (code moved, docs moved) over a change set, for a docs root given
/// relative to the repository (`docs`, `documentation/`).
pub fn classify(paths: &[String], root_rel: &str) -> (Vec<String>, usize) {
    let root = root_rel.trim_end_matches('/');
    let mut code = Vec::new();
    let mut docs = 0;
    for p in paths {
        if p == root || p.starts_with(&format!("{root}/")) {
            docs += 1;
        } else if !p.ends_with(".md") {
            code.push(p.clone());
        }
    }
    (code, docs)
}

/// The docs root as git names it: relative to the repository, `/`-separated.
fn root_rel(repo: &Path, root: &Path) -> String {
    let repo_c = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let root_c = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    root_c
        .strip_prefix(&repo_c)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| root.to_string_lossy().replace('\\', "/"))
}

/// The paths the Stop hook reads as this session's: the working tree and the
/// commits not yet pushed (D-041), each once; and whether any is unpushed.
fn session_paths(repo: &Path) -> (Vec<String>, bool) {
    let mut paths = porcelain_paths(&git_lines(repo, &["status", "--porcelain"]));
    let ahead = git_lines(repo, &["diff", "--name-only", "@{u}..HEAD"]);
    let unpushed = !ahead.is_empty();
    paths.extend(ahead);
    paths.sort();
    paths.dedup();
    (paths, unpushed)
}

/// The lines that name the pages bound to the changed code and, for the
/// commit question, the pages this session changed (R-209, D-142), each page
/// from the repository's top. Empty where no page is bound, and on a tree
/// whose relays say what 0.15.1 said (D-118).
fn bound_lines(repo: &Path, root: &Path, code: &[String], changed: bool) -> String {
    let Ok(tree) = crate::tree::DocTree::load(root) else {
        return String::new();
    };
    if !crate::era::Era::of(&tree).bound_pages() {
        return String::new();
    }
    let top = root_rel(repo, root);
    let at_top = |rel: &str| {
        if top.is_empty() || top == "." {
            rel.to_string()
        } else {
            format!("{}/{rel}", top.trim_end_matches('/'))
        }
    };
    let mut out = String::new();
    let bound: Vec<String> = crate::graph::bound_pages(&tree, repo, code)
        .iter()
        .map(|p| at_top(p))
        .collect();
    if !bound.is_empty() {
        out.push_str(&crate::say::gate_bound(&bound));
    }
    if changed {
        let pages: Vec<String> = session_paths(repo)
            .0
            .into_iter()
            .filter(|p| is_live_in(repo, root, p))
            .collect();
        if !pages.is_empty() {
            out.push_str(&crate::say::gate_crosscheck(&pages));
        }
    }
    out
}

// ───────────────────────────── the four events

/// What a hook hands back: the exit code and what goes to stderr / stdout.
pub struct Reply {
    pub code: u8,
    pub stderr: String,
    pub stdout: String,
}

impl Reply {
    fn ok() -> Self {
        Reply {
            code: 0,
            stderr: String::new(),
            stdout: String::new(),
        }
    }
    fn block(stderr: String) -> Self {
        Reply {
            code: 2,
            stderr,
            stdout: String::new(),
        }
    }
}

/// The gate's words for this tree and this command: the 0.15.1 text on a
/// docsys/0.4 tree; on 0.5 the catalog's, a `git add` named only when the
/// command ran one.
fn gate_words(root: &Path, now: fn(bool) -> String, before: &str, adds: bool) -> String {
    if !crate::era::Era::at(root).journal_from_history() {
        return before.to_string();
    }
    now(adds)
}

pub use crate::say::era_text;

/// PreToolUse on `Bash`: the commit-time question (D-040), asked once per
/// (HEAD, change set) with the marker kept until HEAD moves (D-043), and the
/// dropped-`git add` retry stopped once (D-049).
/// Does this docs root declare the knowledge-base profile? It changes what
/// the hooks guard (the record layer) and what they say (organs, not work
/// types).
/// `.docmeta.yml` `commit_policy:` — `ask` (the default: the gate asks once,
/// D-040) or `require` (D-093: nothing lands without its documentation; the
/// Stop hook holds the session until the work is recorded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitPolicy {
    Ask,
    Require,
}

pub fn commit_policy(root: &Path) -> CommitPolicy {
    if crate::tree::docmeta_value(root, "commit_policy").as_deref() == Some("require") {
        CommitPolicy::Require
    } else {
        CommitPolicy::Ask
    }
}

/// D-093: a commit that bypassed the `require` gate (`DOCSYS_SKIP=1`) is not
/// silent — it becomes a dated debt item the next session sees. Mechanical:
/// the item is derived (date, files), not authored (R-156).
/// The file it wrote, relative to the root.
pub fn record_undocumented_commit(
    root: &Path,
    files: &[String],
    today: &str,
) -> Result<String, String> {
    record_bypass(
        root,
        &format!(
            "- [ ] {today} committed without documentation (DOCSYS_SKIP): {} -- deferred: the session bypassed the gate -- repay when: the next session in this tree names the work and records it",
            shown(files)
        ),
    )
}

/// R-209: under `require` a skip that carried lint errors past the gate is
/// a debt item too, naming the files that hold them (`files` from the
/// repository's top).
pub fn record_lint_bypass(
    root: &Path,
    errors: usize,
    files: &[String],
    today: &str,
) -> Result<String, String> {
    record_bypass(
        root,
        &format!(
            "- [ ] {today} committed past {errors} lint error(s) (DOCSYS_SKIP): {} -- deferred: the gate was bypassed -- repay when: `docsys lint` reports no error",
            shown(files)
        ),
    )
}

/// The first five files, and how many more.
pub(crate) fn shown(files: &[String]) -> String {
    let first: Vec<&str> = files.iter().take(5).map(String::as_str).collect();
    let more = files.len().saturating_sub(first.len());
    if more > 0 {
        format!("{} (+{more} more)", first.join(", "))
    } else {
        first.join(", ")
    }
}

/// One debt line for a bypass: its topic's file on a docsys/0.5 tree
/// (D-124), the ledger before. The file it wrote, relative to the root.
fn record_bypass(root: &Path, line: &str) -> Result<String, String> {
    // the relay and the git hook of one skipped commit write one item: a
    // line the file holds more often than the last commit's file does is
    // this commit's, written already
    let count = |text: &str| text.lines().filter(|l| *l == line).count();
    let recorded = |rel: &str| {
        let now = fs::read_to_string(root.join(rel)).map_or(0, |t| count(&t));
        let committed = crate::git::cmd(root)
            .args(["show", &format!("HEAD:./{rel}")])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map_or(0, |o| count(&String::from_utf8_lossy(&o.stdout)));
        now > committed
    };
    if crate::era::Era::at(root).item_files() {
        let rel = format!(
            "{}/{}.md",
            crate::items::List::Debt.dir(false),
            crate::items::topic_of(line)
        );
        if recorded(&rel) {
            return Ok(rel);
        }
        return crate::items::add(root, crate::items::List::Debt, false, line);
    }
    if recorded("work/debt.md") {
        return Ok("work/debt.md".to_string());
    }
    let path = root.join("work/debt.md");
    let mut text = fs::read_to_string(&path).unwrap_or_else(|_| "# Debt\n".to_string());
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    text.push('\n');
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok("work/debt.md".to_string())
}

/// Stage the records a skipped commit wrote, so the commit carries them
/// (D-148). `files` are relative to the root; the error names each file the
/// commit does not carry and the command that adds it.
pub fn stage_records(repo: &Path, root: &Path, files: &[String]) -> Result<(), String> {
    if files.is_empty() {
        return Ok(());
    }
    let add = |index: Option<&Path>| {
        let mut c = crate::git::cmd(repo);
        if let Some(i) = index {
            c.env("GIT_INDEX_FILE", i);
        }
        c.arg("add")
            .arg("--")
            .args(files.iter().map(|f| root.join(f)))
            .output()
    };
    let mut staged = add(None);
    // `git commit <paths>` commits a temporary index and then keeps the
    // index it locked: the record goes into both, or the next status shows
    // it as removed
    let partial = std::env::var_os("GIT_INDEX_FILE")
        .map(PathBuf::from)
        .filter(|i| {
            i.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("next-index-"))
        });
    if let (Some(temp), Ok(o)) = (partial, &staged) {
        if o.status.success() {
            if let Some(dir) = temp.parent() {
                let kept = dir.join("index.lock");
                if kept.is_file() {
                    staged = add(Some(&kept));
                }
            }
        }
    }
    match staged {
        Ok(o) if o.status.success() => Ok(()),
        failed => {
            let why = failed.map_or_else(
                |e| e.to_string(),
                |o| {
                    String::from_utf8_lossy(&o.stderr)
                        .lines()
                        .next()
                        .unwrap_or("git gave no reason")
                        .to_string()
                },
            );
            let top = crate::fresh::root_rel(repo, root);
            let shown: Vec<String> = files
                .iter()
                .map(|f| {
                    if top.is_empty() {
                        f.clone()
                    } else {
                        format!("{top}/{f}")
                    }
                })
                .collect();
            Err(crate::say::gate_record_unstaged(&shown.join(" "), &why))
        }
    }
}

/// Every check a skipped commit carried past the gate under `require`, each
/// its debt item (R-209): code with no documentation, and lint errors. The
/// files written, relative to the root; the first record that cannot be
/// written ends it.
pub fn record_skipped(
    repo: &Path,
    root: &Path,
    g: &gate::GateOutcome,
    report: &crate::checks::Report,
) -> Result<Vec<String>, String> {
    let today = crate::migrate::today();
    let mut written = Vec::new();
    if !g.code.is_empty() && g.docs == 0 {
        written.push(record_undocumented_commit(root, &g.code, &today)?);
    }
    if g.lint_errors > 0 {
        let top = crate::fresh::root_rel(repo, root);
        let mut files: Vec<String> = Vec::new();
        for f in report
            .findings
            .iter()
            .filter(|f| f.severity == crate::model::Severity::Error)
        {
            let file = if top.is_empty() || f.file == "-" {
                f.file.clone()
            } else {
                format!("{top}/{}", f.file)
            };
            if !files.contains(&file) {
                files.push(file);
            }
        }
        written.push(record_lint_bypass(root, g.lint_errors, &files, &today)?);
    }
    Ok(written)
}

/// The edited file and the session's working directory a payload names —
/// where a hook looks for its tree (D-098).
pub fn payload_places(payload: &str) -> (Option<String>, Option<String>) {
    let Some(j) = parse_json(payload) else {
        return (None, None);
    };
    (
        j.string_at(&["tool_input", "file_path"])
            .map(str::to_string),
        j.string_at(&["cwd"]).map(str::to_string),
    )
}

pub fn is_knowledge_base(root: &Path) -> bool {
    crate::tree::docmeta_value(root, "profile").as_deref() == Some("knowledge-base")
}

/// The `raw/`-relative name of an EXISTING record the tool is about to write
/// over; `None` for anything else — a new file under `raw/inbox/` is a
/// capture and passes.
fn raw_record(repo: &Path, root: &Path, file: &str) -> Option<String> {
    let path = if Path::new(file).is_absolute() {
        PathBuf::from(file)
    } else {
        repo.join(file)
    };
    if !path.is_file() {
        return None;
    }
    let raw = root.join("raw").canonicalize().ok()?;
    let p = path.canonicalize().ok()?;
    let rel = p.strip_prefix(&raw).ok()?;
    Some(format!("raw/{}", rel.to_string_lossy().replace('\\', "/")))
}

pub fn pre_tool_use(repo: &Path, root: &Path, payload: &str, skip: bool) -> Reply {
    let json = parse_json(payload);
    // A knowledge base's record layer: an existing file under raw/ is never
    // overwritten or edited through the agent's tools (R-023) — the one write
    // that is irreversible, and the one this hook blocks (D-076).
    if let Some(j) = &json {
        let tool = j.string_at(&["tool_name"]).unwrap_or("");
        if matches!(tool, "Write" | "Edit" | "MultiEdit" | "NotebookEdit")
            && is_knowledge_base(root)
        {
            if let Some(rel) = j
                .string_at(&["tool_input", "file_path"])
                .and_then(|f| raw_record(repo, root, f))
            {
                return Reply::block(crate::say::raw_record(&rel));
            }
        }
    }
    let cwd = json
        .as_ref()
        .and_then(|j| j.string_at(&["cwd"]))
        .map_or_else(|| repo.to_path_buf(), PathBuf::from);
    let Some(cmd) = json.and_then(|j| j.string_at(&["tool_input", "command"]).map(str::to_string))
    else {
        return Reply::ok();
    };
    if !is_git_commit(&cmd) {
        return Reply::ok();
    }
    let policy = commit_policy(root);
    // a `git add` in the call stages what the commit carries, new files too
    let adds = has_git_add(&cmd);
    let question = if adds && crate::era::Era::at(root).untracked_in_question() {
        gate::run_adding
    } else {
        gate::run
    };
    if skip {
        // D-093: under `require`, each bypass is recorded as debt, never silent
        if policy == CommitPolicy::Require {
            if let Ok((g, report)) = question(repo, root) {
                if let Ok(files) = record_skipped(repo, root, &g, &report) {
                    if let Err(e) = stage_records(repo, root, &files) {
                        return Reply {
                            code: 0,
                            stderr: format!("{e}\n"),
                            stdout: String::new(),
                        };
                    }
                }
            }
        }
        return Reply::ok();
    }
    let (g, report) = match question(repo, root) {
        Ok(x) => x,
        Err(e) => return Reply::block(format!("docsys gate: {e}\n")),
    };
    let v05 = crate::era::Era::at(root).journal_from_history();
    let mut err = String::new();
    if g.lint_errors > 0 {
        for f in &report.findings {
            err.push_str(&format!(
                "{} {} {} [{}] {}\n",
                f.severity.tag(),
                f.rule,
                f.file,
                f.subject,
                f.message
            ));
        }
        err.push_str(&crate::say::lint_block(v05, adds));
        return Reply::block(err);
    }
    if !g.plan_files.is_empty() {
        return Reply::block(crate::say::seed_plan_block(v05, adds, &g.plan_files));
    }
    if g.code.is_empty() || g.docs > 0 {
        return Reply::ok();
    }
    // on docsys/0.5 the commit message is the journal entry: a `Docs:` line in
    // the command — `-m`, or a heredoc's body — answers the question (D-125)
    if crate::era::Era::at(root).journal_from_history() && documented_commit(repo, &cwd, &cmd) {
        return Reply::ok();
    }
    if policy == CommitPolicy::Require {
        // D-093: not a question — a refusal, every time, until the work is recorded
        return Reply::block(era_text(
            root,
            &format!(
                "{}\n{}{}",
                crate::say::gate_undocumented(g.scope, &g.code),
                bound_lines(repo, root, &g.code, true),
                gate_words(root, crate::say::require, crate::say::REQUIRE_015, adds)
            ),
        ));
    }
    // the question — asked once per (HEAD, change set)
    let head =
        git_first(repo, &["rev-parse", "-q", "--verify", "HEAD"]).unwrap_or_else(|| "none".into());
    let mut set = git_lines(repo, &["diff", "--cached", "--name-only"]);
    if set.is_empty() {
        set = git_lines(repo, &["diff", "--name-only"]);
    }
    let key = cksum(&format!("{head}\n{}\n", set.join("\n")));
    let dir = marker_dir(repo);
    let _ = fs::create_dir_all(&dir);
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with(&format!("{head}.")) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    let marker = dir.join(format!("{head}.{key}"));
    if !marker.exists() {
        let _ = fs::write(&marker, format!("add={}\n", u8::from(adds)));
        return Reply::block(era_text(
            root,
            &format!(
                "{}\n{}{}",
                crate::say::gate_undocumented(g.scope, &g.code),
                bound_lines(repo, root, &g.code, true),
                gate_words(root, crate::say::ask, crate::say::ASK_015, adds)
            ),
        ));
    }
    let asked_with_add = fs::read_to_string(&marker)
        .map(|s| s.starts_with("add=1"))
        .unwrap_or(false);
    let retry = dir.join(format!("{head}.{key}.retry"));
    if !adds
        && asked_with_add
        && !git_lines(repo, &["diff", "--name-only"]).is_empty()
        && !retry.exists()
    {
        let _ = fs::write(&retry, "");
        return Reply::block(crate::say::DROPPED_ADD.to_string());
    }
    Reply::ok()
}

fn git_dir(repo: &Path) -> PathBuf {
    git_first(repo, &["rev-parse", "--git-dir"])
        .map(PathBuf::from)
        .map(|p| if p.is_absolute() { p } else { repo.join(p) })
        .unwrap_or_else(std::env::temp_dir)
}

fn marker_dir(repo: &Path) -> PathBuf {
    git_dir(repo).join("docsys-gate")
}

/// The session a payload names, as a file name.
fn session_key(payload: &str) -> String {
    let session = parse_json(payload)
        .and_then(|j| j.string_at(&["session_id"]).map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let safe: String = session
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe.is_empty() {
        "unknown".into()
    } else {
        safe
    }
}

/// Where the reminder a turn ended with waits for the session's next prompt
/// (D-141): under the git directory, one file per session, never in the tree.
fn reminder_dir(repo: &Path) -> PathBuf {
    git_dir(repo).join("docsys-reminder")
}

/// Keep a reminder for the session's next prompt. A reminder that no prompt
/// read within a day belongs to a session that ended: it is removed.
fn keep_reminder(repo: &Path, session: &str, text: &str) {
    let dir = reminder_dir(repo);
    let _ = fs::create_dir_all(&dir);
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > day);
            if old {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    let _ = fs::write(dir.join(session), text);
}

/// The reminder kept for the session, read once.
fn take_reminder(repo: &Path, session: &str) -> String {
    let file = reminder_dir(repo).join(session);
    let text = fs::read_to_string(&file).unwrap_or_default();
    let _ = fs::remove_file(&file);
    text
}

/// A small stable hash for marker names (not cryptographic; identity only).
fn cksum(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Stop: end-of-turn reminder over the working tree AND the commits not yet
/// pushed (D-041). Under `commit_policy: require` it holds the turn once
/// (R-209, D-093); a turn that is not held reads nothing a Stop hook says, so
/// the reminder waits for the session's next prompt (D-141).
pub fn stop(repo: &Path, root: &Path, payload: &str) -> Reply {
    // what this turn ends with replaces what the last one did
    let session = session_key(payload);
    let _ = take_reminder(repo, &session);
    if is_knowledge_base(root) {
        // a knowledge base never holds a turn: all it says waits (D-141)
        let reply = stop_kb(repo, root);
        if !reply.stderr.is_empty() && crate::era::Era::at(root).carried_reminder() {
            keep_reminder(repo, &session, &reply.stderr);
        }
        return reply;
    }
    // D-093: under `require` the end of a turn is where the session's knowledge
    // is captured — the commit may come later, from another session or a
    // person at a terminal, when this conversation is gone. The hook holds
    // the session once (Claude Code sets `stop_hook_active` on the retry).
    let require = commit_policy(root) == CommitPolicy::Require;
    let already_held = parse_json(payload)
        .and_then(|j| match j {
            Json::Obj(fields) => fields
                .iter()
                .find(|(k, _)| k == "stop_hook_active")
                .map(|(_, v)| *v == Json::Bool(true)),
            _ => None,
        })
        .unwrap_or(false);
    // on 0.5 the reason above already names the way out; 0.4 hears 0.15.1
    let held_until = if crate::era::Era::at(root).journal_from_history() {
        crate::say::HELD
    } else {
        crate::say::HELD_015
    };
    let hold = |text: String| -> Reply {
        if require && !already_held {
            Reply::block(era_text(root, &format!("{text}{held_until}")))
        } else {
            // a hold already said it; under `ask` nothing has
            if !require && crate::era::Era::at(root).carried_reminder() {
                keep_reminder(repo, &session, &era_text(root, &text));
            }
            Reply {
                code: 0,
                stderr: text,
                stdout: String::new(),
            }
        }
    };
    let (paths, unpushed) = session_paths(repo);
    let root_rel = root_rel(repo, root);
    let (code, docs) = classify(&paths, &root_rel);
    if code.is_empty() {
        return Reply::ok();
    }
    let where_ = if !unpushed {
        "this session"
    } else {
        "this session (including commits not yet pushed)"
    };
    // docsys/0.5: the journal is history — a commit that changes the docs is
    // an entry, and one that carries `Docs:` records code that needed no page
    // (D-125)
    if crate::era::Era::at(root).journal_from_history() {
        let recorded = docs > 0
            || git_lines(repo, &["log", "--format=%B%x1e", "@{u}..HEAD"])
                .join("\n")
                .split('\u{1e}')
                .any(|m| crate::journal::has_trailer(m.trim_start(), crate::journal::DOCS));
        if recorded {
            return Reply::ok();
        }
        return hold(format!(
            "{}{}",
            crate::say::stop_undocumented(where_),
            bound_lines(repo, root, &code, false)
        ));
    }
    if docs > 0 {
        // Documentation moved with the code — but the session's own record is
        // the journal line (R-101), and a touched draft or a renamed token in
        // a research note is not one. Found live: a public rename updated the
        // research page that named the method and ended with no journal entry.
        let root = root_rel.trim_end_matches('/');
        let journal = if root.is_empty() || root == "." {
            "work/journal.md".to_string()
        } else {
            format!("{root}/work/journal.md")
        };
        if paths.iter().any(|p| p == &journal) {
            return Reply::ok();
        }
        return hold(format!(
            "docs: {where_} changed code and documentation, but work/journal.md did\nnot move — end of session: one journal entry (≤5 lines, links not content).\n"
        ));
    }
    hold(format!(
        "docs: {where_} changed code but no documentation — if a contract\nmoved, the page moves in the SAME session; at minimum add the journal line.\n"
    ))
}

/// Is this edited file a live docs page (under the root, `.md`, not a record
/// or a template)? Paths arrive absolute or repo-relative.
/// A knowledge base has no code-without-docs question; its end-of-turn
/// nudge names what waits: notes in the inbox, errors the gate will stop.
/// Warns, never blocks (R-150).
fn stop_kb(repo: &Path, root: &Path) -> Reply {
    let notes = inbox_notes(root);
    let (report, _) = crate::lint_in(root, Some(repo));
    let errors = report
        .findings
        .iter()
        .filter(|f| f.severity == crate::model::Severity::Error)
        .count();
    Reply {
        code: 0,
        stderr: crate::say::stop_kb(notes, errors),
        stdout: String::new(),
    }
}

/// The notes waiting in a knowledge base's inbox.
fn inbox_notes(root: &Path) -> usize {
    fs::read_dir(root.join("raw/inbox"))
        .map(|it| {
            it.filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
                .count()
        })
        .unwrap_or(0)
}

/// The page the tool just wrote, if it is a live docs page: under the root,
/// `.md`, not a template, an archive, a materialization, the agent layer —
/// and never a `raw/` record, which no tooling edits (R-023). Canonical
/// paths, so a base that is its own repository (`--root .`) works too.
fn is_live_in(repo: &Path, root: &Path, file: &str) -> bool {
    let path = if Path::new(file).is_absolute() {
        PathBuf::from(file)
    } else {
        repo.join(file)
    };
    let (Ok(p), Ok(r)) = (path.canonicalize(), root.canonicalize()) else {
        return false;
    };
    let Ok(tail) = p.strip_prefix(&r) else {
        return false;
    };
    let tail = tail.to_string_lossy().replace('\\', "/");
    tail.ends_with(".md")
        && !tail.starts_with("_archive/")
        && !tail.starts_with("_templates/")
        && !tail.starts_with(".federation/")
        && !tail.starts_with(".claude/")
        && !tail.starts_with("raw/")
}

pub fn is_live_page(file: &str, root_rel: &str) -> bool {
    let root = root_rel.trim_end_matches('/');
    let f = file.replace('\\', "/");
    let inside = f.starts_with(&format!("{root}/")) || f.contains(&format!("/{root}/"));
    let tail = f
        .rsplit_once(&format!("{root}/"))
        .map(|(_, t)| t)
        .unwrap_or("");
    inside
        && f.ends_with(".md")
        && !tail.starts_with("_archive/")
        && !tail.starts_with("_templates/")
}

/// PostToolUse on `Edit|Write`: an edit that changed a verified page's body
/// demotes it (R-024); on a docsys/0.4 tree the page's `updated:` is also
/// bumped, as 0.15 did. `today` is injected so the rewrite is testable.
pub fn post_tool_use(repo: &Path, root: &Path, payload: &str, today: &str) -> Reply {
    // a docsys/0.5 page's date is history's and it carries no verification:
    // nothing to keep (D-122, D-130)
    if !crate::era::Era::at(root).page_verification() {
        return Reply::ok();
    }
    let Some(file) = parse_json(payload).and_then(|j| {
        j.string_at(&["tool_input", "file_path"])
            .map(str::to_string)
    }) else {
        return Reply::ok();
    };
    if !is_live_in(repo, root, &file) {
        return Reply::ok();
    }
    let path = if Path::new(&file).is_absolute() {
        PathBuf::from(&file)
    } else {
        repo.join(&file)
    };
    let Ok(text) = fs::read_to_string(&path) else {
        return Reply::ok();
    };
    let era = crate::era::Era::at(root);
    let bumped = (!era.derived_dates())
        .then(|| bump_updated(&text, today))
        .flatten();
    if let Some(bumped) = bumped {
        let _ = fs::write(&path, &bumped);
    }
    Reply::ok()
}

/// The page with its `updated:` line set to `today`; `None` when the page
/// has no such line (nothing to keep honest) or already says so.
pub fn bump_updated(text: &str, today: &str) -> Option<String> {
    // the frontmatter's own field, read where the parser reads it
    let fields = crate::fm::parse(text)
        .filter(|f| f.body_start > 0)
        .unwrap_or_else(|| crate::fm::parse_fields(text));
    let at = fields.spans.get("updated")?.start;
    let mut changed = false;
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if i == at {
            let nl = if line.ends_with('\n') { "\n" } else { "" };
            let new = format!("updated: {today}{nl}");
            changed = new != line;
            out.push_str(&new);
        } else {
            out.push_str(line);
        }
    }
    changed.then_some(out)
}

/// The knowledge base's first-turn text: organs, not work types (D-076).
pub const KB_ROUTING: &str = "<session-doc-routing>
First turn, knowledge base. Name the organ before anything else — capture,
ingest or lookup; the skill of that name carries the discipline.

capture → ONE new file in raw/inbox/, the note in the user's own words plus
one line on why it is worth keeping; never classify; commit it alone, and
ingest it in this same turn when its page is clear.
ingest → one wiki page per note (id, type, domain,
sources), in the closest declared domain, or a new one added to .docmeta.yml
and named to the person in one line; a claim that contradicts a page goes to
the person with both sources, never over the page; the note moves to
raw/<domain>/ with `docsys raw move <record> <domain>` (bytes untouched,
citing pages' sources
rewritten by the tool). lookup → `docsys
lookup <words>` first; a source (a consumed @namespace/id page, or a record
the person gave as one) answers before a wiki page, each labelled; with
neither, \"not in the base\" is a complete answer.
Before any task, `docsys lookup` its words: a rule or a howto the base holds
is followed.
Learn how the work is done without being asked (AGENTS.md → The loop): a
correction or an \"always\"/\"never\" → a rule at once; a job finished → a
record of its steps, archived with no page, and a second record of the same job
→ a howto with each step's why; a costly failure → its root cause, asking why
until the work can change it. Events, task state and one-off measurements are
not recorded. Doubts: one question at the end of the task.

raw/ is content-immutable: an existing record is never edited or deleted, and
the hook blocks the attempt. Gate: docsys lint (inside the repository).
Speak the person's language, turn by turn — the one they just wrote in; every
file under wiki/ (pages, indexes, open questions) keeps the base's declared
language, whatever the session's own language setting says; code identifiers
are never translated.
When docsys is wrong or in your way: docsys feedback --draft, and ask the
person before filing.
Character and boundaries: AGENTS.md → ## Character.
</session-doc-routing>
";

/// The first session of a base whose character is unset (D-083): propose,
/// ask, write, summarize — in the person's language.
pub const FIRST_RUN: &str = "<first-run>
This base has no character yet (AGENTS.md → ## Character is unset). Before
anything else, propose one and ask the person to confirm or change it: a short
survey, one message, defaults offered, in the language the person just wrote
in. Five items:
1. Name — what they call the assistant (offer one).
2. Address — how the assistant addresses them: name, formal or informal.
3. Tone — plain and brief, warm, or formal; humor or none.
4. Languages — conversation mirrors the person, turn by turn; pages keep the
   base's default_content_language; code identifiers are never translated.
5. Never — what it must never do (defaults: invent what the base does not
   hold, act outward without confirmation, edit a record).
When the person answers, replace the placeholder block under ## Character in
AGENTS.md with the answers (keep everything else in the file), then give a
five-line summary of how you will communicate from now on, and continue with
what the person actually asked. Until they answer, use the defaults.
</first-run>
";

pub const ROUTING: &str = "<session-doc-routing>
First turn. Name the work type before anything else — one of feature, bug,
improvement (refactor, performance, cleanup), research. If the
message makes it clear, state it in one line and proceed; when it is genuinely
ambiguous, ask THAT question first. Read <docs-in-hand> below: this tree already
holds documentation, and the work you are about to do may already have a page
or a work file.

Routing: feature needing a design decision → work/features/ (status: draft);
bug → root cause first: wrong line = the fix, wrong assumption = invariant
in reference/ or a postmortem (test: can it recur?); research = a question
with no decision yet → work/research/ (Question · Tried · Learned · Why no
decision), no code; idea → a question item or a roadmap line, never the permanent layer
before it becomes a decision.
Intent → command: knowledge only people have (an interview, a thread, a
decision someone made) → /docsys-interview; existing code with no pages →
/docsys-seed <feature>; pages that drifted from the code → /docsys-sync.

Contract-surface changes update their documentation in the SAME session.
An id is unique across the whole tree, drafts included.
</session-doc-routing>
";

/// UserPromptSubmit: the routing text, once per session, and the reminder
/// the session's last turn ended with (stdout joins the context on this event
/// only).
pub fn user_prompt_submit(repo: &Path, payload: &str, root: &Path) -> Reply {
    let safe = session_key(payload);
    let reminder = take_reminder(repo, &safe);
    let carried = if reminder.is_empty() {
        String::new()
    } else {
        crate::say::carried_reminder(&reminder)
    };
    let marker = std::env::temp_dir().join(format!(".docsys-intent-{safe}"));
    if marker.exists() {
        return Reply {
            code: 0,
            stderr: String::new(),
            stdout: carried,
        };
    }
    let _ = fs::write(&marker, "");
    let text = if is_knowledge_base(root) {
        // a base without a character runs the survey first (D-083)
        let unset = fs::read_to_string(root.join("AGENTS.md"))
            .is_ok_and(|t| t.contains(crate::agents::CHARACTER_UNSET));
        let waiting = crate::say::inbox_waiting(inbox_notes(root));
        if unset {
            era_text(root, &format!("{FIRST_RUN}{KB_ROUTING}{waiting}"))
        } else {
            era_text(root, &format!("{KB_ROUTING}{waiting}"))
        }
    } else {
        era_text(root, &format!("{ROUTING}{}", tree_digest(root)))
    };
    Reply {
        code: 0,
        stderr: String::new(),
        stdout: format!("{text}{carried}"),
    }
}

/// What this tree already holds, for the first turn (D-093): the work in
/// flight, the open items, the commit policy — so the agent starts from the
/// documentation it has, not from a blank page.
fn tree_digest(root: &Path) -> String {
    let Ok(tree) = crate::tree::DocTree::load(root) else {
        return String::new();
    };
    use crate::fm::Value;
    use crate::tree::Kind;
    let mut flight: Vec<String> = tree
        .pages
        .iter()
        .filter(|p| p.kind == Kind::Tracked)
        .filter_map(|p| {
            let st =
                p.fm.as_ref()?
                    .fields
                    .get("status")
                    .and_then(Value::as_str)?;
            matches!(st, "draft" | "active" | "done").then(|| format!("{} ({st})", p.rel))
        })
        .collect();
    flight.sort();
    let shown: Vec<String> = flight.iter().take(8).cloned().collect();
    let more = flight.len().saturating_sub(shown.len());
    let permanent = tree
        .pages
        .iter()
        .filter(|p| p.kind == Kind::Permanent)
        .count();
    // a docsys/0.5 page carries no verification (D-130)
    let unverified = if !crate::era::Era::of(&tree).page_verification() {
        0
    } else {
        tree.pages
            .iter()
            .filter(|p| p.kind == Kind::Permanent)
            .filter(|p| {
                p.fm.as_ref()
                    .and_then(|f| f.fields.get("verification"))
                    .and_then(Value::as_str)
                    == Some("unverified")
            })
            .count()
    };
    // on docsys/0.5 the block says what routes the pages
    let routes = if crate::era::Era::of(&tree).journal_from_history() {
        ""
    } else {
        "; index.md routes them"
    };
    let mut out = String::from("<docs-in-hand>\n");
    out.push_str(&format!(
        "{permanent} permanent page(s){}{routes}; `docsys lookup <words>` before writing a page.\n",
        if unverified > 0 {
            format!(", {unverified} unverified")
        } else {
            String::new()
        }
    ));
    if shown.is_empty() {
        out.push_str("Work in flight: none.\n");
    } else {
        out.push_str(&format!(
            "Work in flight: {}{}\n",
            shown.join(", "),
            if more > 0 {
                format!(" (+{more} more)")
            } else {
                String::new()
            }
        ));
    }
    if commit_policy(root) == CommitPolicy::Require {
        out.push_str("commit_policy: require — no commit lands without its documentation, and the end of a turn holds until the work is recorded.\n");
    }
    out.push_str("</docs-in-hand>\n");
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn json_strings_decode_every_escape() {
        let j = parse_json(
            r#"{"a":"q\"b\\c\/d\n\t\u00e7\ud83d\ude00","n":[1,-2.5e3,true,null],"o":{"k":"v"}}"#,
        )
        .unwrap();
        assert_eq!(j.string_at(&["a"]), Some("q\"b\\c/d\n\tç😀"));
        assert_eq!(j.string_at(&["o", "k"]), Some("v"));
        assert_eq!(j.string_at(&["n"]), None);
        assert_eq!(j.string_at(&["missing"]), None);
        assert_eq!(parse_json(" { } "), Some(Json::Obj(vec![])));
    }

    #[test]
    fn malformed_json_is_none_never_a_guess() {
        for bad in [
            "",
            "not json",
            "{\"a\":}",
            "{\"a\":\"open}",
            "{\"a\":1} x",
            "{\"a\":\"\\ud83d\"}",
            "{\"a\":\"\\q\"}",
        ] {
            assert_eq!(parse_json(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn heredoc_bodies_are_dropped_and_the_heredoc_line_kept() {
        let cmd = "cat > r.md <<'EOF'\nrun git commit later\nEOF\necho done";
        assert_eq!(command_lines(cmd), vec!["cat > r.md <<'EOF'", "echo done"]);
        assert!(!is_git_commit(cmd));
        assert!(is_git_commit(
            "git commit -q -F - <<'MSG'\nbody\nMSG\ngit push"
        ));
        assert!(is_git_commit(
            "cat <<EOF\ngit commit\nEOF\ngit commit -m real"
        ));
        // <<- strips leading tabs on the terminator
        assert!(!is_git_commit("cat <<-\tEOF\n\tgit commit\n\tEOF"));
        // an unterminated heredoc swallows the rest — nothing after it runs
        assert!(!is_git_commit("cat <<EOF\ngit commit\n"));
        // a number is not a terminator word; `<<` as an operator is not a heredoc
        assert!(is_git_commit("x=$((1<<3)); git commit -m y"));
    }

    #[test]
    fn the_message_options_of_a_commit_are_read_as_git_reads_them() {
        use std::path::PathBuf;
        let at = |dir: &str| PathBuf::from(dir);
        let one = |cmd: &str| {
            let mut calls = super::commit_calls(cmd, &at("/s"));
            assert_eq!(calls.len(), 1, "{cmd}");
            calls.remove(0)
        };
        let c = one("git commit -qF msg.txt");
        assert_eq!((c.file.as_deref(), c.dir), (Some("msg.txt"), at("/s")));
        let c = one("git commit --file='/tmp/a b.txt' -a");
        assert_eq!(c.file.as_deref(), Some("/tmp/a b.txt"));
        let c = one("cd /r && GIT_EDITOR=true git -c x=y -C sub commit --file m");
        assert_eq!((c.file.as_deref(), c.dir), (Some("m"), at("/r/sub")));
        let c = one("git commit -m \"a \\\"b\\\"\" -m'Docs: x'");
        assert_eq!(c.paragraphs, vec!["a \"b\"", "Docs: x"]);
        let c = one("git commit --amend --reuse-message=HEAD~1 -- src/a.rs");
        assert_eq!((c.reuse.as_deref(), c.amend), (Some("HEAD~1"), true));
        let c = one("git add -u; git commit -C HEAD");
        assert_eq!(c.reuse.as_deref(), Some("HEAD"));
        assert!(super::commit_calls("git log -F x; echo git commit", &at("/s")).is_empty());
    }

    #[test]
    fn commit_detection_table() {
        let cases: &[(&str, bool)] = &[
            ("git commit -m x", true),
            ("git   commit -m x", false),
            ("git add -A && git commit -m x", true),
            ("printf \"x\" > y && git commit -m z", true),
            ("git status && git log --oneline -3", false),
            ("grep -rn 'git commit' docs/", true),
            ("gitk && git-commit-graph", false),
            ("echo çekirdek && git commit -m \"günlük\"", true),
            ("", false),
        ];
        for (cmd, want) in cases {
            assert_eq!(is_git_commit(cmd), *want, "{cmd:?}");
        }
        assert!(has_git_add("git add -u src && git commit"));
        assert!(!has_git_add("git commit -m x"));
    }

    #[test]
    fn payload_without_a_command_is_not_a_commit() {
        let t = std::env::temp_dir();
        for p in [
            "",
            "not json",
            r#"{"tool_input":{}}"#,
            r#"{"other":"git commit"}"#,
            r#"{"tool_input":{"command":7}}"#,
        ] {
            let r = pre_tool_use(&t, &t.join("docs"), p, false);
            assert_eq!(r.code, 0, "{p:?}");
        }
    }

    #[test]
    fn porcelain_paths_take_the_new_side_of_a_rename() {
        let lines: Vec<String> = [
            "?? new.rs",
            " M docs/a.md",
            "R  old.md -> docs/b.md",
            "A  kaynak/çekirdek.rs",
            "D  gone.rs",
            "",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            porcelain_paths(&lines),
            vec![
                "new.rs",
                "docs/a.md",
                "docs/b.md",
                "kaynak/çekirdek.rs",
                "gone.rs"
            ]
        );
    }

    #[test]
    fn classification_by_root_and_extension() {
        let paths: Vec<String> = [
            "docs/günlük.md",
            "src/a.rs",
            "AGENTS.md",
            "docs",
            "documentation/x.md",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (code, docs) = classify(&paths, "docs/");
        assert_eq!(code, vec!["src/a.rs"]);
        assert_eq!(docs, 2);
        // under another root, `docs` is just a path without `.md`: code
        let (code, docs) = classify(&paths, "documentation");
        assert_eq!(code, vec!["src/a.rs", "docs"]);
        assert_eq!(docs, 1);
    }

    #[test]
    fn live_page_filter() {
        assert!(is_live_page("/r/docs/reference/a.md", "docs"));
        assert!(is_live_page("docs/reference/kılavuz.md", "docs/"));
        assert!(!is_live_page("/r/docs/_archive/a.md", "docs"));
        assert!(!is_live_page("/r/docs/_templates/a.md", "docs"));
        assert!(!is_live_page("/r/src/a.rs", "docs"));
        assert!(!is_live_page("/r/docs/a.txt", "docs"));
        assert!(!is_live_page("/r/mydocs/a.md", "docs"));
    }

    #[test]
    fn updated_is_bumped_only_when_present_and_stale() {
        assert_eq!(
            bump_updated("---\nid: a\nupdated: 2026-01-01\n---\nbody\n", "2026-08-26").as_deref(),
            Some("---\nid: a\nupdated: 2026-08-26\n---\nbody\n")
        );
        assert_eq!(bump_updated("---\nid: a\n---\n", "2026-08-26"), None);
        assert_eq!(bump_updated("updated: 2026-08-26\n", "2026-08-26"), None);
        assert_eq!(
            bump_updated("updated: x", "2026-08-26").as_deref(),
            Some("updated: 2026-08-26")
        );
    }

    #[test]
    fn updated_is_the_frontmatter_field_and_never_a_body_line() {
        assert_eq!(
            bump_updated(
                "---\nid: a\nupdated: 2026-01-01\n---\nupdated: in the body\n",
                "2026-08-26"
            )
            .as_deref(),
            Some("---\nid: a\nupdated: 2026-08-26\n---\nupdated: in the body\n")
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod render_tests {
    use super::*;

    #[test]
    fn what_render_writes_the_reader_reads_back_unchanged() {
        let text = r#"{"a":[1,true,null,"q\"\\\n\u0001é"],"b":{},"c":[],"d":{"e":-2.5e3}}"#;
        let v = parse_json(text).unwrap();
        let out = v.render();
        assert_eq!(parse_json(&out).unwrap(), v, "{out}");
        assert!(out.starts_with("{\n  \"a\": [\n    1,\n"), "{out}");
        assert!(out.contains("  \"b\": {},\n  \"c\": [],\n"), "{out}");
        assert!(out.ends_with("}\n"), "{out}");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests_routing {
    use super::*;

    /// The first turn routes intents to the commands that serve them; the pin
    /// and feedback lines live in the always-loaded block, once (D-114).
    #[test]
    fn the_routing_names_the_command_for_each_intent_and_nothing_the_block_says() {
        for want in [
            "/docsys-interview",
            "/docsys-seed <feature>",
            "/docsys-sync",
        ] {
            assert!(ROUTING.contains(want), "project routing lacks `{want}`");
        }
        // what the block says (the pin, the link form, `Docs:`, the gate) and
        // what the skill says (`sources:`, the truth line) are not repeated
        for once in [
            "a symbol, never a large file whole",
            "docsys feedback --draft",
            "docsys backlinks",
            "Docs: <why>",
            "[[dir/id]]",
            "Gate: docsys lint",
            "Nothing you write is the truth yet",
        ] {
            assert!(!ROUTING.contains(once), "project routing repeats `{once}`");
        }
        assert!(
            !crate::agents::skill_text().contains("Docs: <why>"),
            "the skill repeats the block's `Docs:` line"
        );
        // a knowledge base's contract is its owner's file: the routing is the
        // feedback line's one home there
        assert!(KB_ROUTING.contains("docsys feedback --draft"));
    }

    /// The texts here speak of a docsys/0.5 journal; a 0.4 tree hears each
    /// phrase as 0.15.1 said it (D-118, D-125).
    #[test]
    fn a_0_4_tree_hears_its_journal_named_as_before() {
        let root = std::env::temp_dir().join(format!("docsys-era-text-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(".docmeta.yml"),
            "spec: docsys/0.4\nprofile: project\n",
        )
        .unwrap();
        let routing = era_text(&root, ROUTING);
        assert!(
            routing.contains("End of session: journal line (≤5 lines, links not content)."),
            "{routing}"
        );
        assert!(routing.contains("wrong line = journal line"), "{routing}");
        assert!(era_text(&root, &crate::say::ask(false)).contains("(or add the journal line)"));
        assert!(era_text(&root, &crate::say::require(false))
            .contains("a journal entry linking these files"));
        assert!(!routing.contains("Docs:"), "{routing}");
        assert!(
            routing.contains("`verification: unverified` (+ sources)"),
            "{routing}"
        );
        assert!(era_text(&root, KB_ROUTING).contains("verified_by and verified_rev"));
        fs::write(
            root.join(".docmeta.yml"),
            "spec: docsys/0.5\nprofile: project\n",
        )
        .unwrap();
        assert_eq!(era_text(&root, ROUTING), ROUTING);
        // a docsys/0.5 page carries no verification (D-130)
        assert!(!crate::agents::skill_text().contains("verif"));
        assert!(!ROUTING.contains("verified_by"));
        let _ = fs::remove_dir_all(&root);
    }
}
