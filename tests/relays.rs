#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
// The relays and the git gate as adopt writes them (D-099, D-100): one command
// form that runs from any directory, the tree's own root in every script, a
// wire recognised in every spelling, a gate git places where it runs hooks —
// a linked worktree included — and a tree that needs a newer docsys named in
// one line. Unix-only: the relays and the gate are bash.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("docsys-relays-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_docsys"))
}

fn path_with(dir: &Path) -> String {
    format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

fn git(dir: &Path, path: &str, args: &[&str]) -> Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("PATH", path)
        .env("DOCSYS_TODAY", "2026-10-02")
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) {
    let real = path_with(bin().parent().unwrap());
    let out = git(dir, &real, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn docsys(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(bin())
        .args(args)
        .current_dir(dir)
        .env("DOCSYS_TODAY", "2026-10-02")
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn repo(name: &str) -> PathBuf {
    let r = tmp(name);
    ok(&r, &["init", "-q"]);
    ok(&r, &["config", "user.email", "t@example.invalid"]);
    ok(&r, &["config", "user.name", "t"]);
    r
}

#[test]
fn adopt_wires_the_project_dir_form_and_bakes_the_trees_root() {
    let r = repo("form");
    let (code, out) = docsys(&r, &["adopt", "--root", "documentation"]);
    assert_eq!(code, 0, "{out}");
    // the commands and skills name the tree's root too, never `docs`
    for asset in [
        "commands/docsys-sync.md",
        "commands/docsys-seed.md",
        "commands/docsys-interview.md",
        "skills/docsys/SKILL.md",
        "skills/docsys-export/SKILL.md",
    ] {
        let text = fs::read_to_string(r.join(".claude").join(asset)).unwrap();
        assert!(
            !text.contains("--root docs")
                && !text.contains("docs/work")
                && !text.contains(" docs/"),
            "{asset} names docs:\n{text}"
        );
    }
    let sync = fs::read_to_string(r.join(".claude/commands/docsys-sync.md")).unwrap();
    assert!(sync.contains("--root documentation"), "{sync}");
    assert!(sync.contains("<sha> -- documentation/`"), "{sync}");
    let settings = fs::read_to_string(r.join(".claude/settings.json")).unwrap();
    // a docsys/0.5 tree runs no post-edit relay (D-130)
    assert!(!settings.contains("post-edit-updated"), "{settings}");
    for name in ["session-intent", "pre-commit-docs", "stop-docs-reminder"] {
        assert!(
            settings.contains(&format!(
                r#""command": "\"$CLAUDE_PROJECT_DIR\"/.claude/hooks/{name}.sh""#
            )),
            "{name}: {settings}"
        );
        let script = fs::read_to_string(r.join(format!(".claude/hooks/{name}.sh"))).unwrap();
        assert!(
            script.contains("${DOCS_ROOT:-documentation}"),
            "{name} defaults to another root: {script}"
        );
        assert!(
            !script.contains(r.to_str().unwrap()),
            "an absolute path: {script}"
        );
        assert!(
            script.contains("cd \"${CLAUDE_PROJECT_DIR:-.}\""),
            "{script}"
        );
    }
    let gate = fs::read_to_string(r.join(".git/hooks/pre-commit")).unwrap();
    assert!(
        gate.contains("docsys gate --repo . --root documentation"),
        "{gate}"
    );
    assert!(
        gate.contains(&format!("# docsys-template: {}", env!("CARGO_PKG_VERSION"))),
        "{gate}"
    );
    let _ = fs::remove_dir_all(&r);
}

#[test]
fn a_relay_already_wired_in_any_spelling_gets_no_second_wire() {
    for spelling in [
        ".claude/hooks/pre-commit-docs.sh",
        "./.claude/hooks/pre-commit-docs.sh",
        "\\\"$CLAUDE_PROJECT_DIR\\\"/.claude/hooks/pre-commit-docs.sh",
        "\\\"$CLAUDE_PROJECT_DIR/.claude/hooks/pre-commit-docs.sh\\\"",
        "bash ${CLAUDE_PROJECT_DIR}/.claude/hooks/pre-commit-docs.sh",
        "cd \\\"$CLAUDE_PROJECT_DIR\\\" && .claude/hooks/pre-commit-docs.sh",
    ] {
        let r = repo("spelling");
        fs::create_dir_all(r.join(".claude")).unwrap();
        fs::write(
            r.join(".claude/settings.json"),
            format!(
                r#"{{"hooks":{{"PreToolUse":[{{"matcher":"Bash","hooks":[{{"type":"command","command":"{spelling}"}}]}}]}}}}"#
            ),
        )
        .unwrap();
        let (code, out) = docsys(&r, &["adopt"]);
        assert_eq!(code, 0, "{out}");
        let settings = fs::read_to_string(r.join(".claude/settings.json")).unwrap();
        assert_eq!(
            settings.matches("pre-commit-docs.sh").count(),
            1,
            "`{spelling}` was wired twice: {settings}"
        );
        assert!(settings.contains("session-intent.sh"), "{settings}");
        let _ = fs::remove_dir_all(&r);
    }
}

#[test]
fn duplicates_fold_into_the_one_form_and_an_owner_wrapper_stays() {
    // the shape a real base had: the same relay wired twice under one event,
    // once wrapped in `cd … &&`, once relative — and an owner's own wrapper
    let mut doc = docsys::hook::parse_json(
        r#"{"hooks":{
            "PreToolUse":[
              {"matcher":"Bash","hooks":[{"type":"command","command":"cd \"$CLAUDE_PROJECT_DIR\" && .claude/hooks/pre-commit-docs.sh"}]},
              {"matcher":"Bash","hooks":[{"type":"command","command":".claude/hooks/pre-commit-docs.sh"}]},
              {"matcher":"Write|Edit","hooks":[{"type":"command","command":".claude/hooks/pre-commit-docs.sh"}]}
            ],
            "Stop":[{"hooks":[{"type":"command","command":"bash -c 'lint; .claude/hooks/stop-docs-reminder.sh'"}]}]
        }}"#,
    )
    .unwrap();
    let changes = docsys::agents::canonicalize_wires(&mut doc).unwrap();
    assert!(changes > 0);
    let out = doc.render();
    assert_eq!(
        out.matches(r#""\"$CLAUDE_PROJECT_DIR\"/.claude/hooks/pre-commit-docs.sh""#)
            .count(),
        2,
        "one wire per matcher: {out}"
    );
    assert!(
        !out.contains(r#""command": ".claude/hooks/pre-commit-docs.sh""#),
        "{out}"
    );
    assert!(
        out.contains("bash -c 'lint; .claude/hooks/stop-docs-reminder.sh'"),
        "{out}"
    );
    assert_eq!(
        docsys::agents::canonicalize_wires(&mut doc),
        Some(0),
        "a second pass changes nothing"
    );
}

/// `git worktree add`, then adopt inside the worktree: `.git` is a file there,
/// and the gate lands where git runs the worktree's hooks.
#[test]
fn adopt_in_a_worktree_writes_a_gate_that_runs() {
    let r = repo("wt-main");
    fs::write(r.join("README.md"), "x\n").unwrap();
    ok(&r, &["add", "README.md"]);
    ok(&r, &["commit", "-qm", "base"]);
    let wt = r.with_file_name(format!("{}-wt", r.file_name().unwrap().to_string_lossy()));
    let _ = fs::remove_dir_all(&wt);
    ok(&r, &["worktree", "add", "-q", wt.to_str().unwrap()]);
    let (code, out) = docsys(&wt, &["adopt"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("git pre-commit gate: written (hard)"), "{out}");
    ok(&wt, &["add", "-A"]);
    ok(&wt, &["commit", "-qm", "adopt"]);
    let (_, dr) = docsys(&wt, &["doctor"]);
    assert!(dr.contains("pre-commit gate reachable"), "{dr}");

    // the gate runs: a dangling link stops the commit, its repair passes
    fs::write(
        wt.join("docs/index.md"),
        fs::read_to_string(wt.join("docs/index.md")).unwrap() + "\nSee [[reference/ghost]].\n",
    )
    .unwrap();
    ok(&wt, &["add", "docs/index.md"]);
    let real = path_with(bin().parent().unwrap());
    let stopped = git(&wt, &real, &["commit", "-qm", "dangling"]);
    assert!(!stopped.status.success(), "the worktree gate did not run");
    fs::write(
        wt.join("docs/index.md"),
        fs::read_to_string(wt.join("docs/index.md"))
            .unwrap()
            .replace("\nSee [[reference/ghost]].\n", "\n"),
    )
    .unwrap();
    ok(&wt, &["add", "docs/index.md"]);
    let passed = git(&wt, &real, &["commit", "-qm", "repaired", "--allow-empty"]);
    assert!(
        passed.status.success(),
        "{}",
        String::from_utf8_lossy(&passed.stderr)
    );
    let _ = fs::remove_dir_all(&wt);
    let _ = fs::remove_dir_all(&r);
}

#[test]
fn a_configured_hooks_path_receives_the_gate() {
    let r = repo("hookspath");
    ok(&r, &["config", "core.hooksPath", "custom-hooks"]);
    let (code, out) = docsys(&r, &["adopt"]);
    assert_eq!(code, 0, "{out}");
    let gate = fs::read_to_string(r.join("custom-hooks/pre-commit")).unwrap();
    assert!(gate.contains("docsys documentation gate"), "{gate}");
    assert!(!r.join(".git/hooks/pre-commit").exists());
    let _ = fs::remove_dir_all(&r);
}

#[test]
fn doctor_names_a_relative_wire_and_an_owner_wrapper() {
    let r = repo("doctor");
    let (code, out) = docsys(&r, &["adopt"]);
    assert_eq!(code, 0, "{out}");
    let s = r.join(".claude/settings.json");
    let text = fs::read_to_string(&s)
        .unwrap()
        .replace(
            r#""\"$CLAUDE_PROJECT_DIR\"/.claude/hooks/session-intent.sh""#,
            r#"".claude/hooks/session-intent.sh""#,
        )
        .replace(
            r#""\"$CLAUDE_PROJECT_DIR\"/.claude/hooks/stop-docs-reminder.sh""#,
            r#""bash -c 'x; .claude/hooks/stop-docs-reminder.sh'""#,
        );
    fs::write(&s, text).unwrap();
    let (code, dr) = docsys(&r, &["doctor"]);
    assert_eq!(code, 0, "relative wires still run from the top: {dr}");
    assert!(
        dr.contains("info `.claude/hooks/session-intent.sh` is wired by a relative path"),
        "{dr}"
    );
    assert!(
        dr.contains("info `bash -c 'x; .claude/hooks/stop-docs-reminder.sh'` wraps a docsys relay"),
        "{dr}"
    );
    let _ = fs::remove_dir_all(&r);
}

#[test]
fn a_base_installed_from_its_own_directory_names_itself_dot() {
    let b = repo("kb");
    let (code, out) = docsys(&b, &["init", "--profile", "knowledge-base", "--root", "."]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = docsys(&b, &["agents", "--kb", "--root", "."]);
    assert_eq!(code, 0, "{out}");
    let script = fs::read_to_string(b.join(".claude/hooks/session-intent.sh")).unwrap();
    assert!(script.contains("${DOCS_ROOT:-.}"), "{script}");
    assert!(!script.contains(b.to_str().unwrap()), "{script}");
    let _ = fs::remove_dir_all(&b);
}

/// A pinned tree under a docsys from before pins (D-120, D-144): it never
/// runs. A relay exits 0 — exit 1 is a hook error to the person and a
/// skipped gate — and the prompt relay says once, on stdout, what installs
/// the pin, with no install for the agent to run; the git gate says it in one
/// line and the commit goes on.
#[test]
fn an_older_docsys_under_upgraded_relays_is_named_in_one_line() {
    let r = repo("skew");
    let (code, out) = docsys(&r, &["adopt"]);
    assert_eq!(code, 0, "{out}");
    ok(&r, &["add", "-A"]);
    ok(&r, &["commit", "-qm", "adopt"]);
    // a docsys from before `--version`: usage on stderr, exit 2
    let stub_dir = tmp("skew-stub");
    let stub = stub_dir.join("docsys");
    fs::write(
        &stub,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'Usage: docsys …' >&2; exit 2; fi\nexit 0\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let stub_path = path_with(&stub_dir);
    // nothing installed where docsys looks for a pin, and the markers apart
    let home = tmp("skew-home");

    let run = |script: &str, session: &str| -> (i32, String, String) {
        let mut child = Command::new("bash")
            .arg(r.join(".claude/hooks").join(script))
            .current_dir(&r)
            .env("PATH", &stub_path)
            .env("CLAUDE_PROJECT_DIR", &r)
            .env("DOCSYS_HOME", &home)
            .env("TMPDIR", &home)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write as _;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{{\"session_id\":\"{session}\"}}").as_bytes())
            .unwrap();
        let o = child.wait_with_output().unwrap();
        (
            o.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    };
    let pin = r.join("docs/.docsys-version");
    let pinned = fs::read_to_string(&pin).unwrap();
    fs::remove_file(&pin).unwrap();

    // control: an unpinned tree, as 0.15 wrote them — no line, the relay runs
    for script in ["pre-commit-docs.sh", "session-intent.sh"] {
        let (code, out, err) = run(script, "unpinned");
        assert_eq!(code, 0, "{script}: {out}{err}");
        assert!(!err.contains("needs docsys"), "{script}: {err}");
    }

    // the tree pins a docsys: every relay exits 0, and only the prompt relay speaks
    fs::write(&pin, &pinned).unwrap();
    let v = env!("CARGO_PKG_VERSION");
    for script in [
        "pre-commit-docs.sh",
        "stop-docs-reminder.sh",
        "session-intent.sh",
    ] {
        let (code, out, err) = run(script, script);
        assert_eq!(code, 0, "{script}: {out}{err}");
        assert_eq!(err, "", "{script}");
        if script == "session-intent.sh" {
            assert_eq!(
                out.trim(),
                format!("docsys: docsys {v}, the version this tree pins, is not installed, so the documentation checks of this repository do not run in this session. Do not install docsys yourself; tell the person once that `cargo install docsys --version {v} --locked` installs it.")
            );
        } else {
            assert_eq!(out, "", "{script}");
        }
    }
    // the git gate says it in one line, and the commit goes on
    fs::write(r.join("notes.txt"), "a change to commit\n").unwrap();
    ok(&r, &["add", "notes.txt"]);
    let out = Command::new("git")
        .args(["commit", "-qm", "a change"])
        .current_dir(&r)
        .env("PATH", &stub_path)
        .env("DOCSYS_HOME", &home)
        .env("DOCSYS_NO_AUTO_INSTALL", "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{said}");
    assert_eq!(
        said.trim(),
        format!("docsys: docsys {v}, the version this tree pins, is not installed, so this commit is not checked here; install: cargo install docsys --version {v} --locked")
    );
    for d in [stub_dir, r, home] {
        let _ = fs::remove_dir_all(d);
    }
}

/// `docsys agents` on a layer adopt already wired says so in one line and
/// prints nothing to merge: following a merge hint there appends a second
/// rules block.
#[test]
fn agents_on_a_wired_layer_has_nothing_to_merge() {
    let r = repo("wired");
    let (code, out) = docsys(&r, &["adopt"]);
    assert_eq!(code, 0, "{out}");
    let (code, out) = docsys(&r, &["agents"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        !out.contains("merge into") && !out.contains(">> AGENTS.md"),
        "{out}"
    );
    assert_eq!(
        out.lines()
            .filter(|l| l.starts_with("the agent layer is wired"))
            .count(),
        1,
        "{out}"
    );
    let _ = fs::remove_dir_all(&r);
}

/// A newcomer's first `docsys --help` says what docsys is, then where to
/// start in a repository (backlog M3): adopt's row, the first listed, says
/// it once, with what adopt writes (D-129).
#[test]
fn help_opens_with_what_docsys_is_and_where_to_start() {
    let r = repo("help");
    let (_, out) = docsys(&r, &["--help"]);
    let head: Vec<&str> = out.lines().take(5).collect();
    let head = head.join("\n");
    assert!(head.starts_with("docsys — "), "{head}");
    let first = out
        .lines()
        .find(|l| l.starts_with("  docsys "))
        .unwrap_or_default();
    assert!(head.contains(first), "{head}");
    assert!(
        first.contains("docsys adopt ")
            && first.contains("a repository starts using docsys")
            && first.contains("the agent rules"),
        "{out}"
    );
    let _ = fs::remove_dir_all(&r);
}
