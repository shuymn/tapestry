use std::fs;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Unchanged,
    Replaced,
}

pub fn copy_if_changed(from: &Path, to: &Path) -> Result<Outcome, String> {
    let bytes = fs::read(from).map_err(|e| format!("{}: {e}", from.display()))?;
    if holds(to, &bytes) {
        return Ok(Outcome::Unchanged);
    }
    let name = to
        .file_name()
        .ok_or_else(|| format!("{} names no file", to.display()))?;
    let tmp = to.with_file_name(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    match fs::write(&tmp, &bytes).and_then(|()| fs::rename(&tmp, to)) {
        Ok(()) => Ok(Outcome::Replaced),
        Err(e) => {
            fs::remove_file(&tmp).ok();
            if holds(to, &bytes) {
                Ok(Outcome::Unchanged)
            } else {
                Err(format!("{}: {e}", to.display()))
            }
        }
    }
}

fn holds(path: &Path, bytes: &[u8]) -> bool {
    fs::metadata(path).is_ok_and(|m| u64::try_from(bytes.len()).is_ok_and(|n| n == m.len()))
        && fs::read(path).is_ok_and(|old| old == bytes)
}
