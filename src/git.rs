//! The one way the binary starts git (D-098).
//!
//! A git hook exports `GIT_DIR` for the repository it runs in, and git's rule
//! is that `GIT_DIR` without `GIT_WORK_TREE` makes the current directory the
//! top of the work tree. Inside a linked worktree's pre-commit hook,
//! `git -C docs rev-parse --show-toplevel` therefore answered `docs/`, every
//! pin path was looked up under it, and 37 pins read as moved. Only the pair
//! is an explicit configuration; a lone `GIT_DIR` is the hook's, and it is
//! dropped. `GIT_INDEX_FILE` stays: it is the index a partial commit writes,
//! and the commit gate must read that one.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// git, run in `dir`, for the repository the tree lives in. Paths come back
/// unquoted (D-048).
pub fn cmd(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(["-c", "core.quotePath=false"]);
    // the guard is this process's, never its children's: a gate git runs
    // resolves the pin itself (D-120)
    c.env_remove(crate::dispatch::GUARD);
    if std::env::var_os("GIT_WORK_TREE").is_none() {
        c.env_remove("GIT_DIR");
    }
    c
}

/// git for another repository — a provider being fetched, a project being
/// read, a repository being created — where nothing a calling hook exported
/// for its own repository may leak in.
pub fn foreign(dir: Option<&Path>) -> Command {
    let mut c = Command::new("git");
    c.env_remove(crate::dispatch::GUARD);
    if let Some(d) = dir {
        c.arg("-C").arg(d);
    }
    c.args(["-c", "core.quotePath=false"]);
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
    ] {
        c.env_remove(var);
    }
    c
}

/// The default branch `origin` names, asked of the remote (D-145).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The branch the remote's `HEAD` names.
    Names(String),
    /// The repository has no `origin` remote.
    Absent,
    /// `origin` named no branch: why, in one line.
    Unreached(String),
}

/// How long `origin` has to answer before the clone's own record is read.
const ASK_SECONDS: u64 = 10;

/// What `origin` names as its default branch now (D-145): a clone's
/// `origin/HEAD` is written when it is cloned and no fetch moves it, so only
/// the remote knows. Asked once per repository and run; nothing in the
/// repository is written.
pub fn origin_head(repo: &Path) -> Origin {
    static ASKED: OnceLock<Mutex<HashMap<PathBuf, Origin>>> = OnceLock::new();
    let key = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let asked = ASKED.get_or_init(Mutex::default);
    if let Some(known) = asked.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return known;
    }
    let origin = ask_origin(repo);
    if let Ok(mut m) = asked.lock() {
        m.insert(key, origin.clone());
    }
    origin
}

fn ask_origin(repo: &Path) -> Origin {
    let set = |args: &[&str]| {
        foreign(Some(repo))
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if !set(&["remote", "get-url", "origin"]) {
        return Origin::Absent;
    }
    let mut c = foreign(Some(repo));
    c.args(["ls-remote", "--symref", "origin", "HEAD"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0");
    // a key that needs its passphrase fails here instead of asking on the
    // terminal; a person's own ssh command is kept
    if std::env::var_os("GIT_SSH_COMMAND").is_none()
        && std::env::var_os("GIT_SSH").is_none()
        && !set(&["config", "--get", "core.sshCommand"])
    {
        c.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let Ok(mut child) = c.spawn() else {
        return Origin::Unreached("git could not be started".to_string());
    };
    let deadline = Instant::now() + Duration::from_secs(ASK_SECONDS);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Origin::Unreached(format!("no answer in {ASK_SECONDS} s"));
            }
        }
    };
    let (mut out, mut err) = (String::new(), String::new());
    if let Some(p) = child.stdout.as_mut() {
        let _ = p.read_to_string(&mut out);
    }
    if let Some(p) = child.stderr.as_mut() {
        let _ = p.read_to_string(&mut err);
    }
    if !status.success() {
        let why = err
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("`git ls-remote` failed");
        return Origin::Unreached(why.to_string());
    }
    out.lines()
        .find_map(|l| {
            l.strip_prefix("ref: refs/heads/")?
                .strip_suffix("\tHEAD")
                .map(str::to_string)
        })
        .map_or_else(
            || Origin::Unreached("its `HEAD` names no branch".to_string()),
            Origin::Names,
        )
}

/// The ref a project another tree learns from is read at, and what named it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultRef {
    pub rev: String,
    /// The branch and the source that named it, for the line that reports
    /// the read.
    pub named: String,
}

/// The ref a project another tree learns from is read at (D-133, D-145):
/// the default branch `origin` names, as this clone last fetched it; with no
/// `origin`, or one that cannot be asked, the clone's own `origin/HEAD`, else
/// the commit `HEAD` names. Never the working tree. `Ok(None)` while the
/// repository has no commit: it has decided nothing yet. `Err` when `origin`
/// names a branch this clone has not fetched.
pub fn default_ref(repo: &Path) -> Result<Option<DefaultRef>, String> {
    let commit = |rev: &str| {
        foreign(Some(repo))
            .args(["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")])
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let branch = |rev: &str| {
        foreign(Some(repo))
            .args(["symbolic-ref", "--quiet", "--short", rev])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let why = match origin_head(repo) {
        Origin::Names(b) => {
            let rev = format!("refs/remotes/origin/{b}");
            if commit(&rev) {
                return Ok(Some(DefaultRef {
                    rev,
                    named: format!("`{b}`, the default branch origin names"),
                }));
            }
            if !commit("HEAD") {
                return Ok(None);
            }
            return Err(format!(
                "origin names `{b}` as its default branch, and this clone has not fetched it; `git fetch origin` reads it"
            ));
        }
        Origin::Absent => "as this repository has no `origin` remote".to_string(),
        Origin::Unreached(w) => format!("as origin could not be asked: {w}"),
    };
    if commit("refs/remotes/origin/HEAD") {
        let named = match branch("refs/remotes/origin/HEAD") {
            Some(b) => format!(
                "`{}`, the branch this clone's `origin/HEAD` names, {why}",
                b.strip_prefix("origin/").unwrap_or(&b)
            ),
            None => format!("this clone's `origin/HEAD`, {why}"),
        };
        return Ok(Some(DefaultRef {
            rev: "refs/remotes/origin/HEAD".to_string(),
            named,
        }));
    }
    if commit("HEAD") {
        let named = match branch("HEAD") {
            Some(b) => format!("`{b}`, the branch checked out, {why}"),
            None => format!("the commit `HEAD` names, {why}"),
        };
        return Ok(Some(DefaultRef {
            rev: "HEAD".to_string(),
            named,
        }));
    }
    Ok(None)
}

/// The top level of the repository `dir` lives in; `None` outside any
/// repository (or when `dir` does not exist).
pub fn toplevel(dir: &Path) -> Option<PathBuf> {
    let out = cmd(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let top = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!top.is_empty()).then(|| PathBuf::from(top))
}

/// The directory git runs this repository's hooks from (D-100): git answers,
/// so `core.hooksPath` is honoured and a linked worktree — where `.git` is a
/// file — gets its common directory's hooks. A git older than 2.31 has no
/// `--path-format`; its answer is relative to `repo`.
pub fn hooks_dir(repo: &Path) -> Option<PathBuf> {
    let ask = |args: &[&str]| {
        cmd(repo)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    if let Some(p) = ask(&["rev-parse", "--path-format=absolute", "--git-path", "hooks"]) {
        return Some(PathBuf::from(p));
    }
    let p = PathBuf::from(ask(&["rev-parse", "--git-path", "hooks"])?);
    Some(if p.is_absolute() { p } else { repo.join(p) })
}

/// Blob contents by id, through one `git cat-file --batch` for the whole run:
/// history checks read a few blobs per page, and a process per blob would
/// make every lint pay for the size of the tree.
pub struct Blobs {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: std::io::BufReader<std::process::ChildStdout>,
}

impl Blobs {
    pub fn open(repo: &Path) -> Option<Blobs> {
        let mut child = cmd(repo)
            .args(["cat-file", "--batch"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let input = child.stdin.take()?;
        let output = std::io::BufReader::new(child.stdout.take()?);
        Some(Blobs {
            child,
            input,
            output,
        })
    }

    /// The blob's text; `None` for an id git does not hold (or the all-zero
    /// id git writes for "no file on this side").
    pub fn read(&mut self, id: &str) -> Option<String> {
        use std::io::{BufRead, Read, Write};
        if id.is_empty() || id.bytes().all(|b| b == b'0') {
            return None;
        }
        writeln!(self.input, "{id}").ok()?;
        self.input.flush().ok()?;
        let mut header = String::new();
        self.output.read_line(&mut header).ok()?;
        let size: usize = header.trim_end().rsplit(' ').next()?.parse().ok()?;
        let mut bytes = vec![0u8; size + 1];
        self.output.read_exact(&mut bytes).ok()?;
        bytes.truncate(size);
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    // The hook environment itself (`GIT_DIR` exported by git) is reproduced
    // on the binary in tests/locate.rs; a unit test cannot set it for this
    // process without racing every other test.
    #[test]
    fn the_top_level_is_found_from_a_subdirectory_and_nothing_outside() {
        let base = std::env::temp_dir().join(format!("docsys-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("repo/docs/reference")).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .current_dir(base.join("repo"))
            .status()
            .unwrap()
            .success());
        let top = toplevel(&base.join("repo/docs/reference")).unwrap();
        assert_eq!(
            top.canonicalize().unwrap(),
            base.join("repo").canonicalize().unwrap()
        );
        assert_eq!(toplevel(&base.join("missing")), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}
