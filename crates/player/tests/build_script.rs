#[path = "../build/dll.rs"]
mod dll;
#[path = "../build/watch.rs"]
mod watch;

use std::fs::{self, File};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use dll::{Outcome, copy_if_changed};

struct Repo {
    _tmp: tempfile::TempDir,
    config: PathBuf,
    main: PathBuf,
    worktree: PathBuf,
}

impl Repo {
    fn git(&self, dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", &self.config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(Stdio::null())
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?}");
    }

    fn with_packed_worktree() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("gitconfig");
        fs::write(&config, "").unwrap();
        let main = tmp.path().join("main");
        fs::create_dir(&main).unwrap();
        let worktree = tmp.path().join("wt");
        let repo = Self {
            _tmp: tmp,
            config,
            main,
            worktree,
        };
        repo.git(&repo.main, &["init", "-q", "-b", "main"]);
        fs::write(repo.main.join("a.txt"), "a").unwrap();
        repo.git(&repo.main, &["add", "a.txt"]);
        repo.git(&repo.main, &["commit", "-q", "-m", "a"]);
        repo.git(&repo.main, &["worktree", "add", "-q", "-b", "wt", "../wt"]);
        repo.git(&repo.main, &["pack-refs", "--all"]);
        repo
    }
}

fn watches(paths: &[PathBuf], tail: &str) -> bool {
    paths.iter().any(|p| p.ends_with(tail))
}

#[test]
fn a_worktree_with_a_packed_branch_watches_existing_files_only() {
    let repo = Repo::with_packed_worktree();
    assert!(!repo.main.join(".git/refs/heads/wt").exists());
    let paths = watch::watched_paths(&repo.worktree);
    assert!(paths.iter().all(|p| p.is_file()), "{paths:?}");
    assert!(watches(&paths, "main/.git/worktrees/wt/HEAD"), "{paths:?}");
    assert!(watches(&paths, "main/.git/packed-refs"), "{paths:?}");
    assert!(!watches(&paths, "main/.git/HEAD"), "{paths:?}");
}

#[test]
fn a_loose_branch_ref_is_watched_once_it_exists() {
    let repo = Repo::with_packed_worktree();
    fs::write(repo.worktree.join("b.txt"), "b").unwrap();
    repo.git(&repo.worktree, &["add", "b.txt"]);
    repo.git(&repo.worktree, &["commit", "-q", "-m", "b"]);
    let paths = watch::watched_paths(&repo.worktree);
    assert!(paths.iter().all(|p| p.is_file()), "{paths:?}");
    assert!(watches(&paths, "main/.git/refs/heads/wt"), "{paths:?}");
    assert!(!watches(&paths, "main/.git/packed-refs"), "{paths:?}");
}

#[test]
fn the_commit_id_is_twelve_hex_digits_and_marks_a_dirty_tree() {
    let repo = Repo::with_packed_worktree();
    let clean = watch::commit_id(&repo.worktree);
    assert_eq!(clean.len(), 12, "{clean}");
    assert!(clean.chars().all(|c| c.is_ascii_hexdigit()), "{clean}");
    fs::write(repo.worktree.join("c.txt"), "c").unwrap();
    assert_eq!(watch::commit_id(&repo.worktree), format!("{clean}-dirty"));
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn an_identical_destination_is_left_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to) = (tmp.path().join("from.dll"), tmp.path().join("to.dll"));
    fs::write(&from, b"same").unwrap();
    fs::write(&to, b"same").unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    File::options()
        .write(true)
        .open(&to)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(copy_if_changed(&from, &to), Ok(Outcome::Unchanged));
    assert_eq!(fs::metadata(&to).unwrap().modified().unwrap(), old);
    assert_eq!(entries(tmp.path()), ["from.dll", "to.dll"]);
}

#[test]
fn a_differing_destination_is_replaced_through_a_temporary_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to) = (tmp.path().join("from.dll"), tmp.path().join("to.dll"));
    let held = tmp.path().join("held.dll");
    fs::write(&from, b"new").unwrap();
    fs::write(&to, b"old").unwrap();
    fs::hard_link(&to, &held).unwrap();
    assert_eq!(copy_if_changed(&from, &to), Ok(Outcome::Replaced));
    assert_eq!(fs::read(&to).unwrap(), b"new");
    assert_eq!(fs::read(&held).unwrap(), b"old");
    assert_eq!(entries(tmp.path()), ["from.dll", "held.dll", "to.dll"]);
}

#[test]
fn a_differing_destination_in_use_is_an_error_and_leaves_no_temporary_file() {
    const FILE_SHARE_READ: u32 = 1;
    let tmp = tempfile::tempdir().unwrap();
    let (from, to) = (tmp.path().join("from.dll"), tmp.path().join("to.dll"));
    fs::write(&from, b"new").unwrap();
    fs::write(&to, b"old").unwrap();
    let _in_use = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&to)
        .unwrap();
    assert!(copy_if_changed(&from, &to).is_err());
    assert_eq!(fs::read(&to).unwrap(), b"old");
    assert_eq!(entries(tmp.path()), ["from.dll", "to.dll"]);
}
