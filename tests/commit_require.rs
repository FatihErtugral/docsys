#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! `commit_policy: require` on the commits that tools and merges make
//! (R-209): the relay reads the message from where git reads it (D-146), a
//! merge answers only for what it adds beyond its parents (D-147), and a
//! skipped commit carries its own debt record (D-148).
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("docsys-require-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_docsys"))
}

/// git with this build first on PATH, so the gate the hooks run is this one.
fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let path = format!(
        "{}:{}",
        bin().parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut c = Command::new("git");
    c.args(args)
        .current_dir(dir)
        .env("PATH", path)
        .env_remove("DOCSYS_DISPATCHED")
        .env_remove("DOCSYS_SKIP")
        .env("DOCSYS_NO_AUTO_INSTALL", "1");
    for (k, v) in env {
        c.env(k, v);
    }
    c.output().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> Output {
    git_env(dir, args, &[])
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = git(dir, args);
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn docsys(dir: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .current_dir(dir)
        .env_remove("DOCSYS_DISPATCHED")
        .env_remove("DOCSYS_SKIP")
        .env("DOCSYS_NO_AUTO_INSTALL", "1")
        .output()
        .unwrap()
}

/// An adopted repository under `commit_policy: require`, its hooks hard.
fn adopted(name: &str) -> PathBuf {
    let repo = tmp(name);
    ok(&repo, &["init", "-q", "-b", "main"]);
    ok(&repo, &["config", "user.email", "t@example.invalid"]);
    ok(&repo, &["config", "user.name", "t"]);
    ok(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
    let out = docsys(&repo, &["adopt"]);
    assert!(out.status.success(), "{out:?}");
    let meta = repo.join("docs/.docmeta.yml");
    let text = fs::read_to_string(&meta).unwrap();
    fs::write(
        &meta,
        text.replace("commit_policy: ask", "commit_policy: require"),
    )
    .unwrap();
    ok(&repo, &["add", "-A"]);
    ok(
        &repo,
        &["commit", "-qm", "adopt", "-m", "Docs: the tree itself"],
    );
    repo
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The Claude Code relay's decision on a Bash call, as `pre-commit-docs.sh`
/// asks it: the payload on stdin, the session's directory in `cwd`.
fn relay(repo: &Path, command: &str, env: &[(&str, &str)]) -> (i32, String) {
    let payload = format!(
        r#"{{"tool_name":"Bash","hook_event_name":"PreToolUse","cwd":{},"tool_input":{{"command":{}}}}}"#,
        json_string(&repo.display().to_string()),
        json_string(command)
    );
    let markers = repo.join(".git/test-markers");
    fs::create_dir_all(&markers).unwrap();
    let mut c = Command::new(bin());
    c.args(["hook", "pre-tool-use", "--root", "docs"])
        .current_dir(repo)
        .env_remove("DOCSYS_DISPATCHED")
        .env_remove("DOCSYS_SKIP")
        .env("DOCSYS_NO_AUTO_INSTALL", "1")
        .env("TMPDIR", &markers)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        c.env(k, v);
    }
    let mut child = c.spawn().unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The commit-msg half's decision on a message file.
fn message_gate(repo: &Path, file: &Path) -> i32 {
    docsys(
        repo,
        &[
            "gate",
            "--repo",
            ".",
            "--root",
            "docs",
            "--message",
            file.to_str().unwrap(),
        ],
    )
    .status
    .code()
    .unwrap_or(-1)
}

/// The relay reads a message from every place git reads one, so it decides
/// as the commit-msg half decides on the same message (D-146).
#[test]
fn the_relay_reads_the_message_where_git_reads_it() {
    let repo = adopted("sources");
    fs::write(repo.join("main.rs"), "fn main() { run() }\n").unwrap();
    ok(&repo, &["add", "main.rs"]);
    let documented = repo.join(".git/documented.txt");
    fs::write(
        &documented,
        "Run on start\n\nDocs: the entry point only calls run\n",
    )
    .unwrap();
    let silent = repo.join(".git/silent.txt");
    fs::write(&silent, "Run on start\n").unwrap();
    assert_eq!(message_gate(&repo, &documented), 0);
    assert_eq!(message_gate(&repo, &silent), 1);
    let doc = documented.display().to_string();
    let sil = silent.display().to_string();
    let r = repo.display().to_string();
    for (command, want) in [
        (format!("git commit -F {doc}"), 0),
        (format!("git commit -q -F{doc}"), 0),
        (format!("git commit --file={doc}"), 0),
        (format!("git commit --file '{doc}'"), 0),
        ("git commit -F .git/documented.txt".to_string(), 0),
        (format!("cd {r} && git commit -F .git/documented.txt"), 0),
        (format!("git -C {r} commit -qF .git/documented.txt"), 0),
        (format!("git add main.rs && git commit -F {doc}"), 0),
        (format!("git commit -F {sil}"), 2),
        (format!("git commit --file={sil}"), 2),
        ("git commit -F .git/missing.txt".to_string(), 2),
    ] {
        let (code, err) = relay(&repo, &command, &[]);
        assert_eq!(code, want, "{command}: {err}");
    }
    // -m keeps its answer
    let (code, err) = relay(
        &repo,
        "git commit -m 'Run on start' -m 'Docs: the entry point only calls run'",
        &[],
    );
    assert_eq!(code, 0, "{err}");
    // a reused message is the commit's
    ok(&repo, &["commit", "-q", "-F", documented.to_str().unwrap()]);
    fs::write(repo.join("main.rs"), "fn main() { run(); }\n").unwrap();
    ok(&repo, &["add", "main.rs"]);
    for command in [
        "git commit -C HEAD",
        "git commit --reuse-message=HEAD",
        "git commit --amend --no-edit",
    ] {
        let (code, err) = relay(&repo, command, &[]);
        assert_eq!(code, 0, "{command}: {err}");
    }
    // the hooks take the same commit
    let out = git(&repo, &["commit", "-q", "-F", documented.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let _ = fs::remove_dir_all(&repo);
}

/// A branch `dev` with a documented code commit, and `main` moved on.
fn diverged(name: &str) -> PathBuf {
    let repo = adopted(name);
    ok(&repo, &["checkout", "-q", "-b", "dev"]);
    fs::write(repo.join("lib.rs"), "pub fn run() {}\n").unwrap();
    fs::write(repo.join("main.rs"), "fn main() { dev() }\n").unwrap();
    ok(&repo, &["add", "lib.rs", "main.rs"]);
    ok(
        &repo,
        &["commit", "-qm", "run", "-m", "Docs: run is internal"],
    );
    ok(&repo, &["checkout", "-q", "main"]);
    repo
}

/// A merge answers for what it adds beyond its parents: the code a parent
/// brings was checked in that parent's history (D-147).
#[test]
fn a_merge_answers_only_for_what_it_adds_beyond_its_parents() {
    // a clean merge: `git merge` runs the commit-msg half alone
    let repo = diverged("merge-clean");
    fs::write(repo.join("util.rs"), "pub fn util() {}\n").unwrap();
    ok(&repo, &["add", "util.rs"]);
    ok(
        &repo,
        &["commit", "-qm", "util", "-m", "Docs: util is internal"],
    );
    let merge_msg = repo.join(".git/MERGE_MSG");
    let out = git(&repo, &["merge", "--no-ff", "-q", "dev"]);
    assert!(out.status.success(), "{out:?}");
    // the merge brought code; the gate on its message still says nothing
    ok(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    ok(&repo, &["merge", "--no-ff", "--no-commit", "-q", "dev"]);
    assert_eq!(message_gate(&repo, &merge_msg), 0);
    let (code, err) = relay(&repo, "git commit --no-edit", &[]);
    assert_eq!(code, 0, "{err}");
    let out = git(&repo, &["commit", "--no-edit"]);
    assert!(out.status.success(), "{out:?}");
    let _ = fs::remove_dir_all(&repo);

    // a conflict resolved to one side's text adds nothing of its own
    let repo = diverged("merge-side");
    fs::write(repo.join("main.rs"), "fn main() { mine() }\n").unwrap();
    ok(&repo, &["add", "main.rs"]);
    ok(
        &repo,
        &["commit", "-qm", "mine", "-m", "Docs: main calls mine"],
    );
    assert!(!git(&repo, &["merge", "-q", "dev"]).status.success());
    ok(&repo, &["checkout", "--theirs", "main.rs"]);
    ok(&repo, &["add", "main.rs"]);
    assert_eq!(message_gate(&repo, &merge_msg), 0);
    let (code, err) = relay(&repo, "git commit --no-edit", &[]);
    assert_eq!(code, 0, "{err}");
    let out = git(&repo, &["commit", "--no-edit"]);
    assert!(out.status.success(), "{out:?}");
    let _ = fs::remove_dir_all(&repo);

    // a resolution that writes code of its own is refused without its why
    let repo = diverged("merge-own");
    fs::write(repo.join("main.rs"), "fn main() { mine() }\n").unwrap();
    ok(&repo, &["add", "main.rs"]);
    ok(
        &repo,
        &["commit", "-qm", "mine", "-m", "Docs: main calls mine"],
    );
    assert!(!git(&repo, &["merge", "-q", "dev"]).status.success());
    fs::write(repo.join("main.rs"), "fn main() { mine(); dev() }\n").unwrap();
    ok(&repo, &["add", "main.rs"]);
    assert_eq!(message_gate(&repo, &merge_msg), 1);
    let (code, err) = relay(&repo, "git commit --no-edit", &[]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("main.rs") && !err.contains("lib.rs"), "{err}");
    let out = git(&repo, &["commit", "--no-edit"]);
    assert!(!out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("main.rs") && !said.contains("lib.rs"),
        "{said}"
    );
    // its why in the merge's message answers it
    let why = repo.join(".git/why.txt");
    fs::write(&why, "Merge branch 'dev'\n\nDocs: main calls both\n").unwrap();
    let command = format!("git commit -F {}", why.display());
    let (code, err) = relay(&repo, &command, &[]);
    assert_eq!(code, 0, "{err}");
    let out = git(&repo, &["commit", "-F", why.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    let parents = ok(&repo, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(parents.split_whitespace().count(), 3, "{parents}");
    let _ = fs::remove_dir_all(&repo);
}

/// A commit the person skips carries its own debt record: the gate stages
/// the item it writes (D-148).
#[test]
fn a_skipped_commit_carries_its_debt_record() {
    for (name, args) in [
        ("skip-staged", vec!["commit", "-q", "-m", "run"]),
        ("skip-all", vec!["commit", "-q", "-a", "-m", "run"]),
        ("skip-only", vec!["commit", "-q", "-m", "run", "main.rs"]),
    ] {
        let repo = adopted(name);
        fs::write(repo.join("main.rs"), "fn main() { run() }\n").unwrap();
        if name == "skip-staged" {
            ok(&repo, &["add", "main.rs"]);
        }
        let out = git_env(&repo, &args, &[("DOCSYS_SKIP", "1")]);
        assert!(out.status.success(), "{name}: {out:?}");
        let files = ok(&repo, &["show", "--name-only", "--format=", "HEAD"]);
        assert!(
            files.lines().any(|l| l == "docs/work/debt/general.md"),
            "{name}: {files}"
        );
        let status = ok(&repo, &["status", "--porcelain"]);
        assert!(status.trim().is_empty(), "{name}: {status}");
        let debt = fs::read_to_string(repo.join("docs/work/debt/general.md")).unwrap();
        assert_eq!(
            debt.matches("committed without documentation (DOCSYS_SKIP): main.rs")
                .count(),
            1,
            "{name}: {debt}"
        );
        let _ = fs::remove_dir_all(&repo);
    }
    // a session started with the skip: its relay and the git hook record
    // the bypass once, in the commit
    let repo = adopted("skip-session");
    fs::write(repo.join("main.rs"), "fn main() { run() }\n").unwrap();
    ok(&repo, &["add", "main.rs"]);
    let (code, err) = relay(&repo, "git commit -m run", &[("DOCSYS_SKIP", "1")]);
    assert_eq!(code, 0, "{err}");
    let out = git_env(
        &repo,
        &["commit", "-q", "-m", "run"],
        &[("DOCSYS_SKIP", "1")],
    );
    assert!(out.status.success(), "{out:?}");
    let files = ok(&repo, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(
        files.lines().any(|l| l == "docs/work/debt/general.md"),
        "{files}"
    );
    let debt = fs::read_to_string(repo.join("docs/work/debt/general.md")).unwrap();
    assert_eq!(
        debt.matches("committed without documentation (DOCSYS_SKIP)")
            .count(),
        1,
        "{debt}"
    );
    let _ = fs::remove_dir_all(&repo);
}
