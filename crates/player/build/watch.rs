use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn commit_id(dir: &Path) -> String {
    let mut id = git(dir, &["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "nogit".into());
    if git(dir, &["--no-optional-locks", "status", "--porcelain"]).is_some_and(|s| !s.is_empty()) {
        id.push_str("-dirty");
    }
    id
}

pub fn watched_paths(dir: &Path) -> Vec<PathBuf> {
    let Some(dirs) = git(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ],
    ) else {
        return Vec::new();
    };
    let mut lines = dirs.lines().map(PathBuf::from);
    let (Some(git_dir), Some(common)) = (lines.next(), lines.next()) else {
        return Vec::new();
    };
    let head = git_dir.join("HEAD");
    let branch = fs::read_to_string(&head)
        .ok()
        .and_then(|h| h.strip_prefix("ref: ").map(|r| common.join(r.trim())))
        .map(|loose| {
            if loose.is_file() {
                loose
            } else {
                common.join("packed-refs")
            }
        });
    let mut paths = vec![
        head,
        git_dir.join("index"),
        git_dir.join("logs").join("HEAD"),
    ];
    paths.extend(branch);
    paths.retain(|p| p.is_file());
    paths
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}
