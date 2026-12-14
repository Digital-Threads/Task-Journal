use anyhow::Context;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Walk up from `start` to a project boundary so that running
/// `task-journal` from `repo/`, `repo/src/`, and `repo/src/foo/bar/`
/// all hash to the same project. Without this normalization, opening
/// Claude Code in a subdir gave an empty journal — broke the
/// "auto-memory" promise.
///
/// Boundary markers, priority order:
/// 1. `.task-journal/` directory — explicit opt-in for sub-projects
///    that intentionally want a separate journal from their parent.
/// 2. `.git` (file or directory) — covers normal checkouts and
///    worktrees alike (a worktree's root holds a `.git` *file*
///    pointing at the real gitdir, but its presence still marks the
///    boundary). Like git itself, a `.git` directory counts only when it
///    holds `HEAD`: Codex's sandbox (bubblewrap) briefly mounts an empty
///    `.git` into a writable root such as `/tmp` while a command runs.
///
/// Falls back to `start` if no marker is found, preserving prior
/// behaviour for non-git scratch directories.
///
/// A linked git worktree maps onto its main checkout, so every worktree of
/// one repository shares one journal. When the main checkout cannot be found
/// (its folder was moved or deleted), the worktree keeps its own root.
pub fn project_root(start: &Path) -> PathBuf {
    main_checkout(start).unwrap_or_else(|| nearest_root(start))
}

/// The root of the working copy `start` is in: its git worktree's own root
/// (not the main checkout), or the `.task-journal` folder of a sub-project;
/// `start` itself outside both. Paths in marks start from it.
pub fn working_copy(start: &Path) -> PathBuf {
    let dir = dunce::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    nearest_root(&dir)
}

/// Every spelling of the root of the working copy `start` is in: as
/// `working_copy` gives it, then, when the shell opened `start` through a
/// symbolic link (its `PWD` leads to `start`), as that link spells it.
pub fn working_copy_spellings(start: &Path) -> Vec<String> {
    let root = working_copy(start);
    let mut roots = vec![root.display().to_string()];

    let here = dunce::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    let Some(pwd) = std::env::var_os("PWD").map(PathBuf::from) else {
        return roots;
    };
    if dunce::canonicalize(&pwd).ok().as_deref() != Some(here.as_path()) {
        return roots;
    }
    let depth = here
        .strip_prefix(&root)
        .map_or(0, |below| below.components().count());
    if let Some(logical) = pwd.ancestors().nth(depth) {
        let logical = logical.display().to_string();
        if !roots.contains(&logical) {
            roots.push(logical);
        }
    }

    roots
}

/// The plain upward walk behind `project_root`, with no worktree mapping.
fn nearest_root(start: &Path) -> PathBuf {
    let mut cur = start;
    loop {
        let git = cur.join(".git");
        if cur.join(".task-journal").is_dir() || git.is_file() || git.join("HEAD").exists() {
            return cur.to_path_buf();
        }
        match cur.parent() {
            Some(p) => cur = p,
            None => return start.to_path_buf(),
        }
    }
}

/// The main checkout of the repository a linked git worktree belongs to.
/// `None` when `dir` is not in a linked worktree: the project is its own
/// main checkout. A worktree's root
/// holds a `.git` file naming its gitdir, whose `commondir` leads to the
/// main repository's `.git`, which lists the worktree in turn; a submodule's
/// gitdir has no `commondir`.
pub fn main_checkout(dir: &Path) -> Option<PathBuf> {
    let dir = dunce::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let root = nearest_root(&dir);
    // A plain file only: a symlinked `.git` could borrow another worktree.
    let dot_git = root.join(".git");
    if !std::fs::symlink_metadata(&dot_git)
        .ok()?
        .file_type()
        .is_file()
    {
        return None;
    }
    let pointer = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir =
        dunce::canonicalize(root.join(pointer.trim().strip_prefix("gitdir:")?.trim())).ok()?;
    let common = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    let common = dunce::canonicalize(gitdir.join(common.trim())).ok()?;

    // Git's own check, both ways: the gitdir sits in the repository's
    // `worktrees/` and names this worktree back. Without it, any folder
    // with a forged `.git` file could pose as a worktree of another repository.
    let back = std::fs::read_to_string(gitdir.join("gitdir")).ok()?;
    let points_back = dunce::canonicalize(gitdir.join(back.trim())).ok()? == dot_git;
    let is_listed = gitdir.parent() == Some(common.join("worktrees").as_path());
    if !points_back || !is_listed || !common.join("HEAD").exists() {
        return None;
    }

    match common.file_name() {
        Some(name) if name == ".git" => common.parent().map(Path::to_path_buf),
        _ => None,
    }
}

pub fn from_path(p: impl AsRef<Path>) -> anyhow::Result<String> {
    Ok(hash_of(&project_root(&canonical(p.as_ref())?)))
}

fn canonical(p: &Path) -> anyhow::Result<PathBuf> {
    // `canonicalize` requires the path to EXIST — it returns ENOENT ("No such
    // file or directory") otherwise. A session can resolve its project
    // dir before the worktree is checked out, which made `task_create`
    // hard-fail on its very first path resolution. When the path is merely
    // absent (not a permission/other error), fall back to a lexical
    // absolutisation that touches no filesystem, so journal resolution still
    // works instead of erroring.
    match dunce::canonicalize(p) {
        Ok(c) => Ok(c),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()))
        }
        Err(e) => Err(e).with_context(|| format!("canonicalize {p:?}")),
    }
}

/// The hashes versions before 1.0 gave this project: its own, and one per
/// linked worktree of its repository, which had a journal of its own then.
/// The worktrees come from `git worktree list`, so one already removed is
/// not among them.
pub fn legacy_hashes(dir: &Path) -> anyhow::Result<Vec<String>> {
    let root = project_root(&canonical(dir)?);
    let mut hashes = vec![hash_of(&root)];

    // A `.task-journal/` sub-project is not a checkout: the repository's
    // worktrees are not its own.
    if !root.join(".git").exists() {
        return Ok(hashes);
    }
    let listed =
        crate::harvest::git(&root, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    for path in listed.lines().filter_map(|l| l.strip_prefix("worktree ")) {
        let path = dunce::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
        let hash = hash_of(&path);
        if !hashes.contains(&hash) {
            hashes.push(hash);
        }
    }

    Ok(hashes)
}

/// The hash of a project root, the same in every version: the first 8 bytes
/// of the SHA-256 of the path, in hex.
pub fn hash_of(root: &Path) -> String {
    let bytes = root.as_os_str().as_encoded_bytes();
    let mut h = Sha256::new();
    h.update(bytes);
    let digest = h.finalize();
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    debug_assert_eq!(hex.len(), 16);
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn same_path_yields_same_hash() {
        let d = TempDir::new().unwrap();
        let a = from_path(d.path()).unwrap();
        let b = from_path(d.path()).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 16, "16 hex chars expected, got: {a}");
    }

    #[test]
    fn nonexistent_path_falls_back_instead_of_erroring() {
        // Regression: `from_path` used to ENOENT on a path that doesn't exist
        // yet (canonicalize requires existence), which made task_create
        // hard-fail in a session whose worktree wasn't checked out.
        let base = TempDir::new().unwrap();
        let missing = base.path().join("not/created/yet");
        let h = from_path(&missing).expect("must not fail on a missing path");
        assert_eq!(h.len(), 16);
        // Deterministic for the same absent path.
        assert_eq!(h, from_path(&missing).unwrap());
    }

    #[test]
    fn different_paths_yield_different_hashes() {
        let d1 = TempDir::new().unwrap();
        let d2 = TempDir::new().unwrap();
        // Make each temp dir its own project root, so the hash is of the temp
        // dir itself — not of a shared ancestor that happens to carry a `.git`
        // (which collapses both to one hash on some machines, e.g. WSL /tmp).
        std::fs::create_dir(d1.path().join(".git")).unwrap();
        std::fs::create_dir(d2.path().join(".git")).unwrap();
        let a = from_path(d1.path()).unwrap();
        let b = from_path(d2.path()).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn subdir_under_git_root_hashes_to_root() {
        // repo/ with .git inside; repo/src/foo/ should normalise to repo/.
        let repo = TempDir::new().unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        std::fs::write(repo.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let sub = repo.path().join("src").join("foo");
        std::fs::create_dir_all(&sub).unwrap();

        let root_hash = from_path(repo.path()).unwrap();
        let sub_hash = from_path(&sub).unwrap();
        assert_eq!(
            root_hash, sub_hash,
            "subdir of a git repo must hash to the repo root, not the subdir"
        );
    }

    #[test]
    fn dot_task_journal_marker_overrides_git_boundary() {
        // repo/.git + repo/sub/.task-journal/. Then sub is its own project
        // (explicit opt-out of the parent's journal).
        let repo = TempDir::new().unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        std::fs::write(repo.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let sub = repo.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::create_dir(sub.join(".task-journal")).unwrap();

        let root_hash = from_path(repo.path()).unwrap();
        let sub_hash = from_path(&sub).unwrap();
        assert_ne!(
            root_hash, sub_hash,
            "subdir with .task-journal/ marker must NOT inherit parent's project hash"
        );
    }

    #[test]
    fn main_checkout_maps_a_worktree_to_its_main_repo() {
        let d = tempfile::TempDir::new().unwrap();
        let main = d.path().join("repo");
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(&main)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        std::fs::create_dir_all(main.join("src")).unwrap();
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ]);
        let wt = d.path().join("wt");
        git(&["worktree", "add", "-q", wt.to_str().unwrap()]);
        std::fs::create_dir_all(wt.join("deep/dir")).unwrap();

        let main_root = dunce::canonicalize(&main).unwrap();
        assert_eq!(main_checkout(&wt.join("deep/dir")), Some(main_root));
        assert_eq!(main_checkout(&main.join("src")), None);
    }

    /// Run `git` in `dir`; the committer identity is test data, passed per call.
    fn git_in(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?} in {dir:?}");
    }

    /// A main checkout `repo` with one commit and a linked worktree `wt` beside it.
    fn repo_with_worktree(base: &Path) -> (PathBuf, PathBuf) {
        let main = base.join("repo");
        std::fs::create_dir_all(&main).unwrap();
        git_in(&main, &["init", "-q"]);
        git_in(&main, &["commit", "-q", "--allow-empty", "-m", "x"]);
        let wt = base.join("wt");
        git_in(&main, &["worktree", "add", "-q", wt.to_str().unwrap()]);
        (main, wt)
    }

    #[test]
    fn linked_worktree_hashes_like_its_main_checkout() {
        let d = TempDir::new().unwrap();
        let (main, wt) = repo_with_worktree(d.path());
        std::fs::create_dir_all(wt.join("deep/dir")).unwrap();

        let main_hash = from_path(&main).unwrap();
        assert_eq!(from_path(&wt).unwrap(), main_hash);
        assert_eq!(from_path(wt.join("deep/dir")).unwrap(), main_hash);
    }

    #[test]
    fn legacy_hashes_name_the_project_and_each_worktree_the_old_way() {
        let d = TempDir::new().unwrap();
        let (main, wt) = repo_with_worktree(d.path());
        // Before 1.0 a worktree's hash was that of its own root.
        let old_hash = |p: &Path| -> String {
            let digest = Sha256::digest(
                dunce::canonicalize(p)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes(),
            );
            digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
        };
        let expected = vec![old_hash(&main), old_hash(&wt)];

        assert_eq!(legacy_hashes(&main).unwrap(), expected);
        assert_eq!(legacy_hashes(&wt.join(".")).unwrap(), expected);

        // A directory outside git has only its own hash.
        let plain = d.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(legacy_hashes(&plain).unwrap(), vec![old_hash(&plain)]);
    }

    #[test]
    fn worktree_with_missing_main_checkout_keeps_its_own_hash() {
        let d = TempDir::new().unwrap();
        let (main, wt) = repo_with_worktree(d.path());
        std::fs::rename(&main, d.path().join("repo-moved")).unwrap();

        let own_root = dunce::canonicalize(&wt).unwrap();
        assert_eq!(from_path(&wt).unwrap(), hash_of(&own_root));
    }

    #[test]
    fn nested_repo_is_its_own_project() {
        let d = TempDir::new().unwrap();
        let outer = d.path().join("outer");
        let inner = outer.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        git_in(&outer, &["init", "-q"]);
        git_in(&inner, &["init", "-q"]);

        assert_ne!(from_path(&outer).unwrap(), from_path(&inner).unwrap());
    }

    #[test]
    fn task_journal_marker_still_splits() {
        let d = TempDir::new().unwrap();
        let (main, wt) = repo_with_worktree(d.path());
        let sub = wt.join("sub");
        std::fs::create_dir_all(sub.join(".task-journal")).unwrap();

        let sub_hash = from_path(&sub).unwrap();
        assert_ne!(sub_hash, from_path(&main).unwrap());
        assert_eq!(
            sub_hash,
            hash_of(&dunce::canonicalize(&sub).unwrap()),
            "a marked subdirectory keeps its own journal even inside a worktree"
        );
    }

    #[test]
    fn a_forged_git_file_cannot_join_another_repository() {
        // A downloaded folder whose `.git` file points, through a gitdir it
        // ships itself, at someone else's repository: git would refuse it,
        // because that repository lists no such worktree. So do we.
        let d = tempfile::TempDir::new().unwrap();
        let victim = d.path().join("victim");
        std::fs::create_dir_all(victim.join(".git")).unwrap();
        std::fs::write(victim.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let forged = d.path().join("forged");
        let fake = forged.join("fake-gitdir");
        std::fs::create_dir_all(&fake).unwrap();
        std::fs::write(
            fake.join("commondir"),
            victim.join(".git").display().to_string(),
        )
        .unwrap();
        std::fs::write(
            fake.join("gitdir"),
            forged.join(".git").display().to_string(),
        )
        .unwrap();
        std::fs::write(forged.join(".git"), format!("gitdir: {}\n", fake.display())).unwrap();

        assert_eq!(main_checkout(&forged), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_git_file_cannot_borrow_a_real_worktree() {
        // A folder whose `.git` is a symlink to a real worktree's `.git`
        // file would pass the two-way check by borrowing that worktree.
        let d = tempfile::TempDir::new().unwrap();
        let main = d.path().join("repo");
        std::fs::create_dir_all(&main).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(&main)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ]);
        let wt = d.path().join("wt");
        git(&["worktree", "add", "-q", wt.to_str().unwrap()]);
        let forged = d.path().join("forged");
        std::fs::create_dir_all(&forged).unwrap();
        std::os::unix::fs::symlink(wt.join(".git"), forged.join(".git")).unwrap();

        assert!(main_checkout(&wt).is_some());
        assert_eq!(main_checkout(&forged), None);
    }

    #[test]
    fn a_git_file_without_a_common_dir_is_its_own_home() {
        // A submodule's `.git` file points into the parent's modules dir,
        // which has no `commondir`: it is a project of its own.
        let d = tempfile::TempDir::new().unwrap();
        let gitdir = d.path().join("parent/.git/modules/sub");
        std::fs::create_dir_all(&gitdir).unwrap();
        let sub = d.path().join("parent/sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();

        assert_eq!(main_checkout(&sub), None);
    }

    #[test]
    fn dot_git_file_in_worktree_root_is_a_boundary() {
        // Worktrees have a `.git` *file* (not a dir) at their root.
        // We must still treat that as a boundary.
        let wt = TempDir::new().unwrap();
        std::fs::write(wt.path().join(".git"), "gitdir: /elsewhere\n").unwrap();
        let sub = wt.path().join("inner");
        std::fs::create_dir(&sub).unwrap();

        let wt_hash = from_path(wt.path()).unwrap();
        let sub_hash = from_path(&sub).unwrap();
        assert_eq!(
            wt_hash, sub_hash,
            "worktree subdir must normalise to worktree root via .git file"
        );
    }

    #[test]
    fn empty_dot_git_dir_is_not_a_boundary() {
        // Codex's bubblewrap sandbox briefly mounts an empty `.git` into a
        // writable root such as `/tmp` while a command runs. Git does not take
        // it for a repository, and the project hash must not flip meanwhile.
        let base = TempDir::new().unwrap();
        let proj = base.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let before = from_path(&proj).unwrap();

        std::fs::create_dir(base.path().join(".git")).unwrap();
        assert_eq!(from_path(&proj).unwrap(), before);
    }
}
