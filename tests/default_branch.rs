#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! A project's default branch is the one its `origin` names when it is asked
//! (D-145): a clone's `origin/HEAD` is written when it is cloned and no fetch
//! moves it, so it can name a branch the remote no longer serves as its
//! default. Only a repository with no `origin`, or one whose `origin` cannot
//! be asked, falls back to what the clone holds, and every read says which
//! source named the branch.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_docsys"))
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "docsys-default-branch-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A docs tree with one reference page, in `repo`'s working tree.
fn docs(repo: &Path, ns: &str) {
    write(
        repo,
        "docs/.docmeta.yml",
        &format!(
            "spec: docsys/0.4\nprofile: project\ndefault_content_language: en\nnamespace: {ns}\n"
        ),
    );
    write(
        repo,
        "docs/index.md",
        "# docs\n\n- [[reference/retry-policy|Retry policy]] -- Retry policy.\n",
    );
    write(
        repo,
        "docs/reference/retry-policy.md",
        "---\nid: retry-policy\ntype: reference\nupdated: 2026-09-02\n---\n# Retry policy\n\n\
         This page states Retry policy; read it before changing it.\n\nFour attempts.\n",
    );
}

/// `docsys assistant` for a new base under `hub`, learning from `hub/projects`.
fn assistant(hub: &Path) -> String {
    let out = Command::new(bin())
        .arg("assistant")
        .arg("--root")
        .arg(hub.join("base"))
        .arg("--projects")
        .arg(hub.join("projects"))
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    text(&out)
}

/// The fetch line `docsys assistant` printed for `ns`.
fn fetched<'a>(said: &'a str, ns: &str) -> &'a str {
    said.lines()
        .find(|l| l.starts_with(&format!("fetch: {ns}: ")))
        .unwrap_or_else(|| panic!("no fetch line for {ns}:\n{said}"))
}

/// A bare remote whose default branch was `master` when it was cloned and is
/// `develop` now: `master` holds no docs tree, `develop` holds one. The clone
/// under `hub/projects/proj` has `develop` checked out, as the person works
/// on it, and its `origin/HEAD` still names `origin/master`.
fn moved(hub: &Path) -> (PathBuf, PathBuf) {
    let src = hub.join("src");
    fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q", "-b", "master"]);
    write(&src, "README.md", "a project\n");
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "the project"]);
    git(&src, &["checkout", "-q", "-b", "develop"]);
    docs(&src, "proj");
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "the docs tree"]);
    git(&src, &["checkout", "-q", "master"]);
    let remote = hub.join("remote.git");
    git(
        hub,
        &[
            "clone",
            "-q",
            "--bare",
            src.to_str().unwrap(),
            remote.to_str().unwrap(),
        ],
    );
    let clone = hub.join("projects/proj");
    fs::create_dir_all(clone.parent().unwrap()).unwrap();
    git(
        hub,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    git(&remote, &["symbolic-ref", "HEAD", "refs/heads/develop"]);
    git(&clone, &["checkout", "-q", "develop"]);
    (remote, clone)
}

fn origin_head(clone: &Path) -> String {
    git(clone, &["symbolic-ref", "refs/remotes/origin/HEAD"])
}

// 1. The reported case: the clone's `origin/HEAD` names `master`, the remote
//    serves `develop`. `assistant` fetches the project at `develop` and says
//    origin named it; the git connector and the workflow's default branch
//    read the same branch; the person's clone is not changed.

#[test]
fn a_clone_whose_origin_head_is_stale_is_read_at_the_branch_origin_names() {
    let hub = tmp("stale");
    let (_, clone) = moved(&hub);
    assert_eq!(origin_head(&clone), "refs/remotes/origin/master");
    let said = assistant(&hub);
    let line = fetched(&said, "proj");
    assert!(
        line.starts_with("fetch: proj: 1 page(s) under .federation/proj/")
            && line.ends_with("; read at `develop`, the default branch origin names"),
        "{line}"
    );
    assert!(hub.join("base/.federation/proj/retry-policy.md").is_file());
    let landed = docsys::inbox::pull_git(
        &hub.join("base"),
        &clone,
        "2000-01-01",
        Some("proj"),
        None,
        true,
    )
    .unwrap();
    assert_eq!(landed.len(), 2, "both commits of develop: {landed:?}");
    let (branch, read) = docsys::workflow::default_branch_read(&clone);
    assert_eq!(branch, "develop");
    assert!(read.contains("origin names"), "{read}");
    assert_eq!(
        origin_head(&clone),
        "refs/remotes/origin/master",
        "the person's clone keeps its origin/HEAD"
    );
}

// 2. A repository with no `origin`: the branch checked out is read, and the
//    line says why.

#[test]
fn a_repository_with_no_origin_is_read_at_its_branch_checked_out() {
    let hub = tmp("no-origin");
    let repo = hub.join("projects/solo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    docs(&repo, "solo");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "the docs tree"]);
    let said = assistant(&hub);
    let line = fetched(&said, "solo");
    assert!(
        line.ends_with(
            "; read at `trunk`, the branch checked out, as this repository has no `origin` remote"
        ),
        "{line}"
    );
    let (branch, read) = docsys::workflow::default_branch_read(&repo);
    assert_eq!(branch, "trunk");
    assert!(read.contains("no `origin` remote"), "{read}");
}

// 3. An `origin` that cannot be asked: the clone's own `origin/HEAD` is read,
//    and the line names it and the reason.

#[test]
fn a_clone_whose_origin_cannot_be_asked_is_read_at_its_own_origin_head() {
    let hub = tmp("unreached");
    let (_, clone) = moved(&hub);
    // the remote serves develop again in the clone's own record, then moves
    // away: origin/HEAD is all this clone has
    git(
        &clone,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/develop",
        ],
    );
    let gone = hub.join("gone.git");
    git(
        &clone,
        &["remote", "set-url", "origin", gone.to_str().unwrap()],
    );
    let said = assistant(&hub);
    let line = fetched(&said, "proj");
    assert!(
        line.starts_with("fetch: proj: 1 page(s) under .federation/proj/")
            && line.contains(
                "; read at `develop`, the branch this clone's `origin/HEAD` names, as origin could not be asked: "
            ),
        "{line}"
    );
    let (branch, read) = docsys::workflow::default_branch_read(&clone);
    assert_eq!(branch, "develop");
    assert!(read.contains("origin could not be asked"), "{read}");
}
