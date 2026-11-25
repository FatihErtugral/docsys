#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! A team repository comes onto the files docsys writes and keeps, with no
//! file of its own beside them: its runners' labels are taken (D-111), a
//! workflow an earlier docsys gave to its owner is named with the command
//! that moves it onto the template (D-117), and the adoption report, a
//! checklist done once, stays gone once a commit removed it (D-097).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const V: &str = env!("CARGO_PKG_VERSION");
const WORKFLOW: &str = ".github/workflows/docsys.yml";

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_docsys"))
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("docsys-standard-{name}-{}", std::process::id()));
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

fn path() -> String {
    format!(
        "{}:{}",
        bin().parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// `program args` in `dir`, with this build first on the PATH, no install,
/// a release of stand-in sha256 values, and git's identity set.
fn run(dir: &Path, program: &str, args: &[&str], releases: &str) -> Output {
    Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("PATH", path())
        .env("DOCSYS_NO_AUTO_INSTALL", "1")
        .env("DOCSYS_RELEASES", releases)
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

fn ok(dir: &Path, program: &str, args: &[&str], releases: &str) -> String {
    let out = run(dir, program, args, releases);
    assert!(out.status.success(), "{program} {args:?}: {}", text(&out));
    text(&out)
}

/// A release at `file://…` that holds a `.sha256` file for each target.
fn release(name: &str) -> String {
    let dir = tmp(&format!("release-{name}"));
    let at = dir.join(format!("v{V}"));
    fs::create_dir_all(&at).unwrap();
    for (target, digit) in [
        ("x86_64-unknown-linux-musl", "1"),
        ("aarch64-unknown-linux-musl", "2"),
        ("x86_64-apple-darwin", "3"),
        ("aarch64-apple-darwin", "4"),
    ] {
        let file = format!("docsys-v{V}-{target}.tar.gz");
        fs::write(
            at.join(format!("{file}.sha256")),
            format!("{}  {file}\n", digit.repeat(64)),
        )
        .unwrap();
    }
    format!("file://{}", dir.display())
}

fn repo(name: &str) -> PathBuf {
    let repo = tmp(name);
    ok(&repo, "git", &["init", "-q", "-b", "main"], "");
    repo
}

// 1. D-111: an organisation's runner label, `self-runner:default`, is a
//    label; it is single-quoted in `runs-on`, and the workflow is the one
//    docsys keeps — stamped, and untouched to the next upgrade.

#[test]
fn an_organisations_runner_labels_get_the_workflow_docsys_keeps() {
    let releases = release("labels");
    let repo = repo("labels");
    fs::create_dir_all(repo.join(".github/workflows")).unwrap();
    let out = run(
        &repo,
        bin().to_str().unwrap(),
        &[
            "adopt",
            "--repo",
            ".",
            "--root",
            "docs",
            "--no-report",
            "--ci-install",
            "release",
            "--ci-runner",
            "self-runner:default,team_scalability",
        ],
        &releases,
    );
    assert!(out.status.success(), "{}", text(&out));
    let wf = fs::read_to_string(repo.join(WORKFLOW)).unwrap();
    assert!(
        wf.starts_with(&format!("# docsys-template: {V} sha256:")),
        "{wf}"
    );
    assert!(
        wf.contains("    runs-on: ['self-runner:default', team_scalability]\n"),
        "{wf}"
    );
    ok(&repo, "git", &["add", "-A"], "");
    ok(
        &repo,
        "git",
        &["-c", "core.hooksPath=/dev/null", "commit", "-qm", "adopt"],
        "",
    );
    let idle = ok(&repo, bin().to_str().unwrap(), &["upgrade"], &releases);
    assert!(!idle.contains("ci-workflow"), "{idle}");
    // a label with a quote, `$` or a space is still refused
    for bad in ["self'runner", "${{ matrix.os }}", "a label"] {
        let out = run(
            &repo,
            bin().to_str().unwrap(),
            &["adopt", "--no-report", "--ci-runner", bad],
            &releases,
        );
        assert_eq!(out.status.code(), Some(2), "{bad}: {}", text(&out));
        assert!(text(&out).contains("is not a runner label"), "{bad}");
    }
}

// 2. D-117: a workflow docsys 0.11–0.15 wrote ("edit freely, it is not
//    regenerated") and its owner edited is named by the leftover check, with
//    the one command that moves it onto the template; that command leaves a
//    workflow the next upgrade keeps current.

#[test]
fn an_earlier_workflow_its_owner_edited_is_named_with_the_command_that_moves_it() {
    let releases = release("earlier");
    let repo = repo("earlier");
    ok(
        &repo,
        bin().to_str().unwrap(),
        &["adopt", "--no-report"],
        &releases,
    );
    let earlier = include_str!("../migrations/workflow-0.11-0.14.yml")
        .replace("@ROOT@", "docs")
        .replace(
            "    runs-on: ubuntu-latest\n",
            "    runs-on: [self-runner:default, 'req:2cpu']\n",
        );
    fs::create_dir_all(repo.join(".github/workflows")).unwrap();
    fs::write(repo.join(WORKFLOW), &earlier).unwrap();
    ok(&repo, "git", &["add", "-A"], "");
    ok(
        &repo,
        "git",
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "a hand-kept workflow",
        ],
        "",
    );
    let plan = ok(&repo, bin().to_str().unwrap(), &["upgrade"], &releases);
    let command = format!(
        "rm {WORKFLOW} && docsys adopt --root docs --no-report --ci-runner 'self-runner:default,req:2cpu'"
    );
    let row = plan
        .lines()
        .find(|l| l.starts_with("info    ci-workflow"))
        .unwrap_or_else(|| panic!("no row names the earlier workflow:\n{plan}"));
    assert!(
        row.contains("a workflow docsys 0.11–0.15 wrote and its owner edited since")
            && row.ends_with(&format!(": `{command}`")),
        "{row}"
    );
    // the command, as the person runs it
    ok(&repo, "sh", &["-c", &command], &releases);
    let wf = fs::read_to_string(repo.join(WORKFLOW)).unwrap();
    assert!(
        wf.starts_with(&format!("# docsys-template: {V} sha256:")),
        "{wf}"
    );
    assert!(
        wf.contains("    runs-on: ['self-runner:default', 'req:2cpu']\n"),
        "{wf}"
    );
    ok(&repo, "git", &["add", "-A"], "");
    ok(
        &repo,
        "git",
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "the workflow docsys keeps",
        ],
        "",
    );
    let idle = ok(&repo, bin().to_str().unwrap(), &["upgrade"], &releases);
    assert!(!idle.contains("ci-workflow"), "{idle}");
}

// 3. D-097: the adoption report is a checklist done once. It says it goes
//    when its checklist is done; once a commit removed it, a re-run does not
//    write it again and names that commit; `--report-dir` asks for it.

#[test]
fn a_removed_adoption_report_stays_gone() {
    let repo = repo("report");
    let docsys = bin();
    let docsys = docsys.to_str().unwrap();
    ok(&repo, docsys, &["adopt"], "");
    let report = fs::read_to_string(repo.join("ADOPTION.md")).unwrap();
    ok(&repo, "git", &["add", "-A"], "");
    ok(
        &repo,
        "git",
        &["-c", "core.hooksPath=/dev/null", "commit", "-qm", "adopt"],
        "",
    );
    ok(&repo, "git", &["rm", "-q", "ADOPTION.md"], "");
    ok(
        &repo,
        "git",
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "the checklist is done",
        ],
        "",
    );
    let removed = ok(&repo, "git", &["log", "-1", "--format=%h"], "");
    let again = ok(&repo, docsys, &["adopt"], "");
    assert!(!repo.join("ADOPTION.md").exists(), "{again}");
    assert!(
        again.contains(&format!(
            "ADOPTION.md: not written — commit {} removed it",
            removed.trim()
        )),
        "{again}"
    );
    assert!(
        report.contains("then remove this file: a later `docsys adopt` does not write it again"),
        "{report}"
    );
    ok(&repo, docsys, &["adopt", "--report-dir", "."], "");
    assert!(repo.join("ADOPTION.md").is_file());
}
