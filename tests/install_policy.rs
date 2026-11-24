#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! D-144: one install policy for the git hooks and the agent relays. The
//! version a tree pins runs, first on the PATH wherever it is installed; a
//! missing or older docsys is installed first by the tree's installer; an
//! install that cannot be done is said in one line and stops nothing; a relay
//! exits 0 and says it once per session. And the installer itself (D-138):
//! `--check`, `CDPATH`, an unset `HOME`, an existing binary it trusts only by
//! its version. Every repository and release here is a temporary one: the
//! release is the binary under test, archived and served over `file://`.

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const V: &str = env!("CARGO_PKG_VERSION");
const TOOLS: &str = "/usr/bin:/bin";
const TARGETS: [(&str, &str); 4] = [
    ("x86_64-unknown-linux-musl", "Linux-x86_64"),
    ("aarch64-unknown-linux-musl", "Linux-aarch64"),
    ("x86_64-apple-darwin", "Darwin-x86_64"),
    ("aarch64-apple-darwin", "Darwin-arm64"),
];

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_docsys"))
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("docsys-install-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn git(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = git(dir, args);
    assert!(out.status.success(), "git {args:?}: {}", text(&out));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn executable(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// This machine's `uname -s`-`uname -m` and its release target.
fn this_target() -> (&'static str, &'static str) {
    let uname = |flag: &str| {
        let o = Command::new("uname").arg(flag).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let here = format!("{}-{}", uname("-s"), uname("-m"));
    TARGETS
        .iter()
        .find(|(_, u)| *u == here)
        .map(|(t, u)| (*t, *u))
        .expect("a platform docsys releases")
}

/// A release of the binary under test at `file://<dir>`: this platform's
/// archive with its real sha256, and a sha256 for the other three. Returns
/// the release location and the four (target, sha256) pairs.
fn release(name: &str) -> (String, Vec<(String, String)>) {
    let dir = tmp(&format!("release-{name}"));
    let at = dir.join(format!("v{V}"));
    let (here, _) = this_target();
    let stage = dir.join(format!("docsys-v{V}-{here}"));
    fs::create_dir_all(&stage).unwrap();
    fs::copy(bin(), stage.join("docsys")).unwrap();
    fs::create_dir_all(&at).unwrap();
    let archive = at.join(format!("docsys-v{V}-{here}.tar.gz"));
    let tar = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&dir)
        .arg(format!("docsys-v{V}-{here}"))
        .output()
        .unwrap();
    assert!(tar.status.success(), "{}", text(&tar));
    let real = docsys::fresh::sha256_hex(&fs::read(&archive).unwrap());
    let sums = TARGETS
        .iter()
        .zip(["1", "2", "3", "4"])
        .map(|((t, _), d)| {
            let hex = if *t == here {
                real.clone()
            } else {
                d.repeat(64)
            };
            (t.to_string(), hex)
        })
        .collect();
    (format!("file://{}", dir.display()), sums)
}

/// A repository adopted by the binary under test on a docsys/0.6 tree, with
/// the tree's installer of this release; committed.
fn adopted(name: &str, sums: &[(String, String)]) -> PathBuf {
    let repo = tmp(name);
    ok(&repo, &["init", "-q", "-b", "main"]);
    let out = Command::new(bin())
        .args(["adopt", "--no-report"])
        .current_dir(&repo)
        .env("DOCSYS_NO_AUTO_INSTALL", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        fs::read_to_string(repo.join("docs/.docsys-version"))
            .unwrap()
            .trim(),
        V
    );
    fs::write(
        repo.join("docs/.docsys-install"),
        docsys::workflow::installer_text(V, sums),
    )
    .unwrap();
    fs::write(repo.join("app.js"), "export const a = 1;\n").unwrap();
    ok(&repo, &["add", "-A"]);
    ok(
        &repo,
        &["-c", "core.hooksPath=/dev/null", "commit", "-qm", "adopt"],
    );
    repo
}

/// A docsys that answers `--version` with an older release and writes
/// `ran` beside itself when anything else runs it.
fn older(dir: &Path) -> PathBuf {
    let stub = dir.join("docsys");
    executable(
        &stub,
        &format!(
            "#!/bin/sh\ncase \"$1\" in --version) echo 'docsys 0.16.1 (spec docsys/0.5)'; exit 0 ;; esac\necho \"$*\" >> \"{}\"\nexit 1\n",
            dir.join("ran").display()
        ),
    );
    dir.to_path_buf()
}

struct Env<'a> {
    path: String,
    home: &'a Path,
    releases: &'a str,
    no_install: bool,
}

/// Runs the clone's git pre-commit hook as git would.
fn pre_commit(repo: &Path, env: &Env) -> Output {
    let mut cmd = Command::new("sh");
    cmd.arg(".git/hooks/pre-commit")
        .current_dir(repo)
        .env("PATH", &env.path)
        .env("HOME", env.home)
        .env("DOCSYS_RELEASES", env.releases)
        .env_remove("DOCSYS_HOME")
        .env_remove("DOCSYS_DISPATCHED")
        .env_remove("DOCSYS_NO_AUTO_INSTALL")
        .env_remove("DOCSYS_SKIP");
    if env.no_install {
        cmd.env("DOCSYS_NO_AUTO_INSTALL", "1");
    }
    cmd.output().unwrap()
}

/// Runs one relay with a hook event of session `session` on stdin.
fn relay(repo: &Path, script: &str, session: &str, env: &Env) -> Output {
    let mut cmd = Command::new("bash");
    cmd.arg(repo.join(".claude/hooks").join(script))
        .current_dir(repo)
        .env("PATH", &env.path)
        .env("HOME", env.home)
        .env("TMPDIR", env.home)
        .env("CLAUDE_PROJECT_DIR", repo)
        .env("DOCSYS_RELEASES", env.releases)
        .env_remove("DOCSYS_HOME")
        .env_remove("DOCSYS_DISPATCHED")
        .env_remove("DOCSYS_NO_AUTO_INSTALL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if env.no_install {
        cmd.env("DOCSYS_NO_AUTO_INSTALL", "1");
    }
    let mut child = cmd.spawn().unwrap();
    let event = format!(
        "{{\"session_id\":\"{session}\",\"hook_event_name\":\"x\",\"tool_name\":\"Bash\",\"tool_input\":{{\"command\":\"ls\"}},\"prompt\":\"hello\"}}"
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(event.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn installed(home: &Path) -> PathBuf {
    home.join(".docsys/versions").join(V).join("bin/docsys")
}

// 1. The git hook: no docsys, an older one, the pin installed beside an
//    older one, an install that fails, and one that is not allowed.

#[test]
fn the_git_hook_installs_a_missing_or_older_docsys_and_runs_the_gate() {
    let (releases, sums) = release("git");
    let repo = adopted("git", &sums);
    // no docsys at all: installed, then the gate runs with it
    let home = tmp("git-home-none");
    let env = Env {
        path: TOOLS.to_string(),
        home: &home,
        releases: &releases,
        no_install: false,
    };
    let out = pre_commit(&repo, &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(installed(&home).is_file(), "{}", text(&out));
    assert!(
        text(&out).contains(&format!(
            "docsys: installed docsys {V}, the version this tree pins"
        )),
        "{}",
        text(&out)
    );
    assert!(text(&out).contains("-- 0 error(s)"), "{}", text(&out));
    // an older docsys on the PATH and no cargo: installed, the older one never runs
    let home = tmp("git-home-older");
    let stub = older(&tmp("git-older"));
    let env = Env {
        path: format!("{}:{TOOLS}", stub.display()),
        home: &home,
        releases: &releases,
        no_install: false,
    };
    let out = pre_commit(&repo, &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(installed(&home).is_file(), "{}", text(&out));
    assert!(text(&out).contains("-- 0 error(s)"), "{}", text(&out));
    assert!(!stub.join("ran").exists(), "the older docsys ran the gate");
    // the pin installed and an older docsys first on the PATH: the pin runs
    let out = pre_commit(&repo, &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(!text(&out).contains("installed docsys"), "{}", text(&out));
    assert!(
        !stub.join("ran").exists(),
        "the older docsys shadowed the pin"
    );
    // an install that fails: one line, and the commit is not stopped
    let gone = format!("file://{}/no-release-here", tmp("git-gone").display());
    let home = tmp("git-home-fail");
    let env = Env {
        path: format!("{}:{TOOLS}", stub.display()),
        home: &home,
        releases: &gone,
        no_install: false,
    };
    let out = pre_commit(&repo, &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(said.lines().count(), 1, "{said}");
    assert!(
        said.contains(&format!(
            "docsys: docsys {V}, the version this tree pins, could not be installed ("
        )) && said
            .contains("so this commit is not checked here; install: bash docs/.docsys-install"),
        "{said}"
    );
    // an install DOCSYS_NO_AUTO_INSTALL forbids: one line, nothing installed
    let env = Env {
        path: TOOLS.to_string(),
        home: &home,
        releases: &releases,
        no_install: true,
    };
    let out = pre_commit(&repo, &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(!installed(&home).exists());
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        format!("docsys: docsys {V}, the version this tree pins, is not installed, so this commit is not checked here; install: bash docs/.docsys-install")
    );
}

// 2. The commit-msg half: a commit heard the pre-commit half, so it says
//    nothing and installs nothing; a merge, which runs it alone, installs.

#[test]
fn the_commit_msg_half_installs_only_for_a_merge() {
    let (releases, sums) = release("msg");
    let repo = adopted("msg", &sums);
    let home = tmp("msg-home");
    let run = |msg_file: &str| {
        fs::write(repo.join(".git").join(msg_file), "a change\n\nDocs: none\n").unwrap();
        Command::new("sh")
            .args([".git/hooks/commit-msg", &format!(".git/{msg_file}")])
            .current_dir(&repo)
            .env("PATH", TOOLS)
            .env("HOME", &home)
            .env("DOCSYS_RELEASES", &releases)
            .env_remove("DOCSYS_HOME")
            .env_remove("DOCSYS_NO_AUTO_INSTALL")
            .output()
            .unwrap()
    };
    let out = run("COMMIT_EDITMSG");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(text(&out), "");
    assert!(!installed(&home).exists());
    let out = run("MERGE_MSG");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(installed(&home).is_file(), "{}", text(&out));
}

// 3, 4. The relays: an install that fails is said once a session, on the
//       prompt relay's stdout, with no install for the agent to run; every
//       relay exits 0; one that installs hands the event to the binary.

#[test]
fn a_relay_installs_once_a_session_says_it_once_and_exits_0() {
    let (releases, sums) = release("relay");
    let repo = adopted("relay", &sums);
    let gone = format!("file://{}/no-release-here", tmp("relay-gone").display());
    let home = tmp("relay-home-fail");
    let stub = older(&tmp("relay-older"));
    let env = Env {
        path: format!("{}:{TOOLS}", stub.display()),
        home: &home,
        releases: &gone,
        no_install: false,
    };
    let first = relay(&repo, "session-intent.sh", "s1", &env);
    assert_eq!(first.status.code(), Some(0), "{}", text(&first));
    let said = String::from_utf8_lossy(&first.stdout).to_string();
    assert!(
        said.contains(&format!("docsys: docsys {V}, the version this tree pins, could not be installed ("))
            && said.contains("Do not install docsys yourself; tell the person once that `bash docs/.docsys-install` installs it."),
        "{said}"
    );
    assert!(!said.contains("without asking"), "{said}");
    // the same session: no second try, no second line, from any relay
    for script in [
        "session-intent.sh",
        "pre-commit-docs.sh",
        "stop-docs-reminder.sh",
    ] {
        let again = relay(&repo, script, "s1", &env);
        assert_eq!(again.status.code(), Some(0), "{script}: {}", text(&again));
        assert_eq!(text(&again), "", "{script}");
    }
    // another session is told again
    let other = relay(&repo, "pre-commit-docs.sh", "s2", &env);
    assert_eq!(other.status.code(), Some(0), "{}", text(&other));
    assert!(!stub.join("ran").exists(), "the older docsys ran a relay");
    // a session whose install works: the binary gets the event
    let home = tmp("relay-home-ok");
    let env = Env {
        path: format!("{}:{TOOLS}", stub.display()),
        home: &home,
        releases: &releases,
        no_install: false,
    };
    let out = relay(&repo, "session-intent.sh", "s3", &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(installed(&home).is_file(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("<session-doc-routing>"),
        "{}",
        text(&out)
    );
    assert!(!stub.join("ran").exists(), "the older docsys ran a relay");
}

// 5. The pin read trims a CR, as the installer reads it: a CRLF checkout
//    finds the installed pin.

#[test]
fn a_crlf_pin_finds_the_installed_version() {
    let (releases, sums) = release("crlf");
    let repo = adopted("crlf", &sums);
    let home = tmp("crlf-home");
    fs::create_dir_all(installed(&home).parent().unwrap()).unwrap();
    fs::copy(bin(), installed(&home)).unwrap();
    fs::write(repo.join("docs/.docsys-version"), format!("{V}\r\n")).unwrap();
    let env = Env {
        path: TOOLS.to_string(),
        home: &home,
        releases: &releases,
        no_install: true,
    };
    let out = pre_commit(&repo, &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(!text(&out).contains("not installed"), "{}", text(&out));
    let out = relay(&repo, "pre-commit-docs.sh", "crlf", &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(!text(&out).contains("not installed"), "{}", text(&out));
}

// 6. A spec from docsys/0.6 on, docsys/1.0 included, is scoped: its gate is
//    hard and runs no separate refs.

#[test]
fn a_1_x_spec_keeps_the_hard_scoped_gate() {
    let (releases, sums) = release("spec1");
    let repo = adopted("spec1", &sums);
    let meta = repo.join("docs/.docmeta.yml");
    let t = fs::read_to_string(&meta).unwrap();
    fs::write(&meta, t.replace("spec: docsys/0.6", "spec: docsys/1.0")).unwrap();
    let home = tmp("spec1-home");
    let at = installed(&home);
    let log = home.join("calls");
    // the pinned docsys, failing every gate and writing what it was asked
    executable(
        &at,
        &format!(
            "#!/bin/sh\necho \"$1\" >> \"{}\"\ncase \"$1\" in --version) echo 'docsys {V} (spec docsys/0.6)' ;; *) exit 1 ;; esac\n",
            log.display()
        ),
    );
    let env = Env {
        path: TOOLS.to_string(),
        home: &home,
        releases: &releases,
        no_install: true,
    };
    let out = pre_commit(&repo, &env);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("gate") && !calls.contains("refs"), "{calls}");
}

// 7. The installer: `--check` on every platform's line with no download;
//    `CDPATH`; an unset `HOME`; an existing binary trusted only by its
//    version.

#[test]
fn the_installer_checks_every_platform_and_trusts_only_its_version() {
    let (releases, sums) = release("installer");
    let repo = adopted("installer", &sums);
    let apart = tmp("installer-check-home");
    let check = |envs: &[(&str, &str)]| {
        let mut cmd = Command::new("bash");
        cmd.args(["docs/.docsys-install", "--check"])
            .current_dir(&repo)
            .env("DOCSYS_HOME", &apart)
            .env("DOCSYS_RELEASES", "file:///no-release-is-read");
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    };
    let out = check(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(
        text(&out).contains(&format!("docsys {V} is pinned for every platform")),
        "{}",
        text(&out)
    );
    // CDPATH holding `.` makes `cd` print its directory
    let out = check(&[("CDPATH", ".:/tmp")]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    // one broken entry, one missing, a pin that names another version
    let good = fs::read_to_string(repo.join("docs/.docsys-install")).unwrap();
    let broken = good.replacen(&"2".repeat(64), &"2".repeat(63), 1);
    let missing: String = good
        .lines()
        .filter(|l| !l.starts_with("  Darwin-x86_64)"))
        .map(|l| format!("{l}\n"))
        .collect();
    for (case, installer) in [("broken", broken), ("missing", missing)] {
        fs::write(repo.join("docs/.docsys-install"), installer).unwrap();
        let out = check(&[]);
        assert_eq!(out.status.code(), Some(1), "{case}: {}", text(&out));
        assert!(
            text(&out).contains("no line pins the "),
            "{case}: {}",
            text(&out)
        );
    }
    fs::write(repo.join("docs/.docsys-install"), &good).unwrap();
    fs::write(repo.join("docs/.docsys-version"), "0.0.1\n").unwrap();
    let out = check(&[]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    fs::write(repo.join("docs/.docsys-version"), format!("{V}\n")).unwrap();
    // no HOME and no DOCSYS_HOME: one line that names what to set
    let out = Command::new("env")
        .args([
            "-i",
            &format!("PATH={TOOLS}"),
            "bash",
            "docs/.docsys-install",
            "--print-dir",
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("neither DOCSYS_HOME nor HOME is set; set DOCSYS_HOME"),
        "{}",
        text(&out)
    );
    // a binary left where the pin goes that is not the pin is replaced
    let home = tmp("installer-home");
    let dest = home.join("versions").join(V).join("bin/docsys");
    executable(&dest, "#!/bin/sh\necho 'docsys 0.0.1'\n");
    let out = Command::new("bash")
        .args(["docs/.docsys-install", "--print-dir"])
        .current_dir(&repo)
        .env("DOCSYS_HOME", &home)
        .env("DOCSYS_RELEASES", &releases)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(fs::read(&dest).unwrap(), fs::read(bin()).unwrap());
    let left: Vec<_> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, vec!["docsys".to_string()], "a temporary name stayed");
}

// 8. D-117: a hook that is a link to a file the repository tracks. In a
//    linked worktree the move writes that file in the worktree and commits
//    it, never the main checkout's copy through the link; in the main
//    checkout it commits it, and stages no hook inside the git directory.

/// A repository adopted by the binary under test whose pre-commit hook is a
/// link to its tracked `.claude/hooks/pre-commit.sh`, the gate block in that
/// file behind this version.
fn linked(name: &str) -> PathBuf {
    let repo = tmp(name);
    ok(&repo, &["init", "-q", "-b", "main"]);
    executable(
        &repo.join(".claude/hooks/pre-commit.sh"),
        "#!/bin/sh\n# the repository's own hook\n",
    );
    std::os::unix::fs::symlink(
        "../../.claude/hooks/pre-commit.sh",
        repo.join(".git/hooks/pre-commit"),
    )
    .unwrap();
    let out = Command::new(bin())
        .args(["adopt", "--no-report"])
        .current_dir(&repo)
        .env("DOCSYS_NO_AUTO_INSTALL", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let script = repo.join(".claude/hooks/pre-commit.sh");
    let t = fs::read_to_string(&script).unwrap();
    let stamp = format!("# docsys-template: {V}");
    assert!(
        t.contains(&stamp),
        "adopt wrote no block into the linked file: {t}"
    );
    fs::write(&script, t.replace(&stamp, "# docsys-template: 0.18.0")).unwrap();
    ok(&repo, &["add", "-A"]);
    ok(
        &repo,
        &["-c", "core.hooksPath=/dev/null", "commit", "-qm", "adopt"],
    );
    repo
}

fn upgrade(dir: &Path) -> Output {
    Command::new(bin())
        .args(["upgrade", "--apply", "--commit"])
        .current_dir(dir)
        .env("DOCSYS_NO_AUTO_INSTALL", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "commit.gpgsign")
        .env("GIT_CONFIG_VALUE_0", "false")
        .output()
        .unwrap()
}

#[test]
fn a_linked_hook_is_written_and_committed_in_its_own_checkout() {
    let main = linked("linked-main");
    let wt = tmp("linked-wt");
    fs::remove_dir_all(&wt).unwrap();
    ok(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "probe",
            wt.to_str().unwrap(),
            "main",
        ],
    );
    let out = upgrade(&wt);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        ok(&main, &["status", "--short"]),
        "",
        "the main checkout was written"
    );
    let stamp = format!("# docsys-template: {V}");
    assert!(fs::read_to_string(wt.join(".claude/hooks/pre-commit.sh"))
        .unwrap()
        .contains(&stamp));
    let files = ok(&wt, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(
        files.lines().any(|l| l == ".claude/hooks/pre-commit.sh"),
        "{files}"
    );
    // the main checkout: committed, and no hook inside .git staged
    let out = upgrade(&main);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains("pathspec"), "{}", text(&out));
    let files = ok(&main, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(
        files.lines().any(|l| l == ".claude/hooks/pre-commit.sh"),
        "{files}"
    );
    assert!(main.join(".git/hooks/commit-msg").is_file());
    assert_eq!(ok(&main, &["status", "--short"]), "");
}

// 9. D-138: the default branch a move narrows a `push:` to is named with
//    the ref it was read from.

#[test]
fn the_default_branch_is_named_with_the_ref_it_was_read_from() {
    let repo = tmp("branch");
    ok(&repo, &["init", "-q", "-b", "develop"]);
    fs::write(repo.join("a.txt"), "a\n").unwrap();
    ok(&repo, &["add", "-A"]);
    ok(&repo, &["commit", "-qm", "a"]);
    let (branch, read) = docsys::workflow::default_branch_read(&repo);
    assert_eq!(branch, "develop");
    assert!(read.contains("current branch"), "{read}");
    // a clone whose origin/HEAD was set at clone time to another branch
    ok(
        &repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/master",
        ],
    );
    let (branch, read) = docsys::workflow::default_branch_read(&repo);
    assert_eq!(branch, "master");
    assert!(
        read.contains("`origin/HEAD`") && read.contains("git remote set-head origin --auto"),
        "{read}"
    );
}

// 10. The texts: `help gate` names refs (D-136); `/docsys-upgrade` waits
//     for the person's yes (D-104); `/docsys-crosscheck` names what a debt
//     takes and the repository's subject format (D-131).

#[test]
fn the_gate_help_and_the_command_texts_say_what_they_do() {
    let out = Command::new(bin()).args(["help", "gate"]).output().unwrap();
    assert!(text(&out).contains("refs"), "{}", text(&out));
    let (_, sums) = release("texts");
    let repo = adopted("texts", &sums);
    let upgrade = fs::read_to_string(repo.join(".claude/commands/docsys-upgrade.md")).unwrap();
    let step1 = upgrade.split("\n2. ").next().unwrap();
    assert!(
        step1.contains("Stop there and wait for their answer; then"),
        "{step1}"
    );
    let cross = fs::read_to_string(repo.join(".claude/commands/docsys-crosscheck.md")).unwrap();
    assert!(cross.contains("`docsys help debt` names"), "{cross}");
    assert!(cross.contains("recent commits"), "{cross}");
}

// 11. A tree with no pin and no installer names the cargo install with no
//     `--version`, never an empty one.

#[test]
fn an_unpinned_tree_names_the_install_with_no_empty_version() {
    let (releases, sums) = release("unpinned");
    let repo = adopted("unpinned", &sums);
    fs::remove_file(repo.join("docs/.docsys-version")).unwrap();
    fs::remove_file(repo.join("docs/.docsys-install")).unwrap();
    let home = tmp("unpinned-home");
    let env = Env {
        path: TOOLS.to_string(),
        home: &home,
        releases: &releases,
        no_install: false,
    };
    let out = pre_commit(&repo, &env);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "docsys: docsys is not installed, so this commit is not checked here; install: cargo install docsys --locked"
    );
}
