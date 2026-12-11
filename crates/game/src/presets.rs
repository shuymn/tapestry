use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use bms_model::TimeUs;
use rules::{BUILT_IN_PRESETS, RulePreset, built_in};
use rules_toml::{PresetFileError, check_user_preset_name, read_preset_file};

pub const POLL_INTERVAL: TimeUs = TimeUs(250_000);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "`{0}` is neither a built-in preset ({built_ins}) nor a user preset in the presets folder",
    built_ins = BUILT_IN_PRESETS.join(", ")
)]
pub struct UnknownPreset(pub String);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ShelfError {
    #[error(transparent)]
    Unknown(UnknownPreset),
    #[error(transparent)]
    Preset(PresetFileError),
    #[error("the presets folder {} cannot be listed: {kind}", .path.display())]
    Io { path: PathBuf, kind: io::ErrorKind },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetChange {
    Reloaded,
    Failed(PresetFileError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetStep {
    Prev,
    Next,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollDeadline {
    next: Option<TimeUs>,
}

impl PollDeadline {
    pub const fn due(&mut self, now: TimeUs) -> bool {
        if let Some(t) = self.next
            && now.0 < t.0
        {
            return false;
        }
        self.next = Some(TimeUs(now.0.saturating_add(POLL_INTERVAL.0)));
        true
    }

    #[must_use]
    pub const fn next(&self, now: TimeUs) -> TimeUs {
        match self.next {
            Some(t) => t,
            None => now,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub name: &'a str,
    pub built_in: bool,
    pub chosen: bool,
    pub preset: Option<&'a RulePreset>,
    pub error: Option<&'a PresetFileError>,
}

#[derive(Clone, Debug)]
struct UserPreset {
    modified: Option<SystemTime>,
    preset: Option<RulePreset>,
    error: Option<PresetFileError>,
}

#[derive(Clone, Debug)]
pub struct Shelf {
    dir: PathBuf,
    built_ins: Vec<RulePreset>,
    users: BTreeMap<String, UserPreset>,
    user_chosen: bool,
    current: RulePreset,
    deadline: PollDeadline,
    revision: u64,
    listing_error: Option<PresetFileError>,
}

impl Shelf {
    pub fn open(dir: PathBuf, chosen: &str) -> Result<Self, ShelfError> {
        let unknown = || ShelfError::Unknown(UnknownPreset(chosen.to_owned()));
        let built_in_chosen = built_in(chosen);
        if built_in_chosen.is_none() {
            check_user_preset_name(chosen).map_err(|_| unknown())?;
        }
        let user_chosen = built_in_chosen.is_none().then_some(chosen);
        let mut users = BTreeMap::new();
        let mut listing_error = None;
        match list(&dir) {
            Ok(files) => {
                read(&mut users, &files, &dir, user_chosen);
            }
            Err(kind) if built_in_chosen.is_none() => {
                return Err(ShelfError::Io { path: dir, kind });
            }
            Err(kind) => listing_error = Some(PresetFileError::io(dir.clone(), kind)),
        }
        let current = match built_in_chosen {
            Some(p) => p,
            None => {
                let user: &UserPreset = users.get(chosen).ok_or_else(unknown)?;
                match (&user.preset, &user.error) {
                    (_, Some(e)) => return Err(ShelfError::Preset(e.clone())),
                    (Some(p), None) => p.clone(),
                    (None, None) => return Err(unknown()),
                }
            }
        };
        Ok(Self {
            dir,
            built_ins: BUILT_IN_PRESETS
                .iter()
                .filter_map(|n| built_in(n))
                .collect(),
            users,
            user_chosen: user_chosen.is_some(),
            current,
            deadline: PollDeadline::default(),
            revision: 0,
            listing_error,
        })
    }

    #[must_use]
    pub fn chosen_name(&self) -> &str {
        &self.current.id
    }

    #[must_use]
    pub const fn chosen(&self) -> &RulePreset {
        &self.current
    }

    #[must_use]
    pub fn entries(&self) -> Vec<Entry<'_>> {
        let built_ins = self.built_ins.iter().map(|p| Entry {
            name: &p.id,
            built_in: true,
            chosen: !self.user_chosen && p.id == self.current.id,
            preset: Some(p),
            error: None,
        });
        let users = self.users.iter().map(|(name, u)| Entry {
            name,
            built_in: false,
            chosen: self.user_chosen && *name == self.current.id,
            preset: u.preset.as_ref(),
            error: u.error.as_ref(),
        });
        built_ins.chain(users).collect()
    }

    #[must_use]
    pub fn chosen_error(&self) -> Option<&PresetFileError> {
        self.users
            .get(&self.current.id)
            .filter(|_| self.user_chosen)
            .and_then(|u| u.error.as_ref())
    }

    #[must_use]
    pub const fn listing_error(&self) -> Option<&PresetFileError> {
        self.listing_error.as_ref()
    }

    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub const fn deadline(&self) -> PollDeadline {
        self.deadline
    }

    pub const fn set_deadline(&mut self, deadline: PollDeadline) {
        self.deadline = deadline;
    }

    pub fn poll(&mut self, now: TimeUs) -> Option<PresetChange> {
        if !self.deadline.due(now) {
            return None;
        }
        self.check()
    }

    pub fn check(&mut self) -> Option<PresetChange> {
        let chosen = self.user_chosen.then(|| self.current.id.clone());
        let chosen = chosen.as_deref();
        let before = chosen
            .and_then(|c| self.users.get(c))
            .and_then(|u| u.error.clone());
        let mut changed = match list(&self.dir) {
            Ok(files) => {
                let cleared = self.listing_error.take().is_some();
                read(&mut self.users, &files, &self.dir, chosen) | cleared
            }
            Err(kind) => {
                let e = PresetFileError::io(self.dir.clone(), kind);
                let mut changed = self.listing_error.as_ref() != Some(&e);
                if let Some(u) = chosen.and_then(|c| self.users.get_mut(c)) {
                    changed |= u.error.as_ref() != Some(&e);
                    u.error = Some(e.clone());
                    u.modified = None;
                }
                self.listing_error = Some(e);
                changed
            }
        };
        let change = self.chosen_change(chosen, before);
        changed |= change.is_some();
        if changed {
            self.revision += 1;
        }
        change
    }

    pub fn step(&mut self, step: PresetStep) -> bool {
        let _ = self.check();
        let listed = self.listing_error.is_none();
        let entries = self.entries();
        let n = entries.len();
        let Some(at) = entries.iter().position(|e| e.chosen) else {
            return false;
        };
        let next = (1..n)
            .map(|k| match step {
                PresetStep::Next => (at + k) % n,
                PresetStep::Prev => (at + n - k) % n,
            })
            .filter_map(|i| entries.get(i))
            .find_map(|e| {
                let usable = e.error.is_none() && (e.built_in || listed);
                e.preset
                    .filter(|_| usable)
                    .map(|p| (p.clone(), !e.built_in))
            });
        let Some((preset, user)) = next else {
            return false;
        };
        self.current = preset;
        self.user_chosen = user;
        self.revision += 1;
        true
    }

    fn chosen_change(
        &mut self,
        chosen: Option<&str>,
        before: Option<PresetFileError>,
    ) -> Option<PresetChange> {
        let user = self.users.get(chosen?)?;
        let recovered = before.is_some() && user.error.is_none();
        if let Some(p) = &user.preset
            && (*p != self.current || recovered)
        {
            self.current = p.clone();
            return Some(PresetChange::Reloaded);
        }
        match &user.error {
            Some(e) if before.as_ref() != Some(e) => Some(PresetChange::Failed(e.clone())),
            _ => None,
        }
    }
}

type Listed = (String, PathBuf, Option<SystemTime>);

fn read(
    users: &mut BTreeMap<String, UserPreset>,
    files: &[Listed],
    dir: &Path,
    chosen: Option<&str>,
) -> bool {
    let mut changed = false;
    for (name, path, modified) in files {
        let known = users.get(name);
        if modified.is_some() && known.is_some_and(|u| u.modified == *modified) {
            continue;
        }
        let user = match read_preset_file(path) {
            Ok((preset, read_at)) => UserPreset {
                modified: read_at,
                preset: Some(preset),
                error: None,
            },
            Err(e) => UserPreset {
                modified: *modified,
                preset: known.and_then(|u| u.preset.clone()),
                error: Some(e),
            },
        };
        changed |= known.is_none_or(|k| k.preset != user.preset || k.error != user.error);
        users.insert(name.clone(), user);
    }
    users.retain(|name, u| {
        if files.iter().any(|(n, ..)| n == name) {
            return true;
        }
        if chosen != Some(name.as_str()) {
            changed = true;
            return false;
        }
        let gone = PresetFileError::io(user_preset_path(dir, name), io::ErrorKind::NotFound);
        changed |= u.error.as_ref() != Some(&gone);
        u.error = Some(gone);
        u.modified = None;
        true
    });
    changed
}

fn user_preset_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.toml"))
}

fn list(dir: &Path) -> Result<Vec<Listed>, io::ErrorKind> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.kind()),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.kind())?;
        let path = entry.path();
        let is_toml = path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("toml"));
        let Some(stem) = path.file_stem() else {
            continue;
        };
        let file_type = entry.file_type().ok();
        if !is_toml || file_type.is_some_and(|t| t.is_dir()) {
            continue;
        }
        let modified = fs::symlink_metadata(&path).and_then(|m| m.modified()).ok();
        files.push((stem.to_string_lossy().into_owned(), path, modified));
    }
    Ok(files)
}
