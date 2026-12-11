//! | Kind | Gate before its callbacks at `0.8.9` |
//! |---|---|
//! | system and plain image, text, sliders' conditions and timer, gauge, lanes, covers | none |
//! | grouped image, image set | selector not negative (`SkinImage.java:127-132`) |
//! | number | value given and no sentinel (`SkinNumber.java:138-150`) |
//! | a value slider's value | the element drew (`SkinSlider.java:104-113`) |
//! | judge, outer | a judgment exists (`SkinJudge.java:98-103`) |
//! | judge, grade part | its slot selected (`SkinJudge.java:105-116`) |
//! | judge, combo part | its grade drew (`SkinJudge.java:122-126`): not written |

use skin_model::{JudgeSlot, ScreenKind};

use super::ops::{self, Cond};
use super::property::IndexProp;

use super::report::{NoteKind, Object, ScheduleWhy, Severity};
use super::{Bga, Common, Cx, Dst, Op, Prop};
use crate::error::ImportError;
use crate::lua::{Disposition, Unsupported};
use crate::tree::NONE;

const INERT: &str = "an authored `op`, `draw` or `timer` inert without an authored key";

/// Where an image record's source leads, as the source resolves its path
/// (`JSONSkinLoader.java:497-501`, `SkinLoader.java:95-130`): the file
/// choice substituted first, then the resulting name classified.
pub(super) enum Resolved {
    Absent,
    /// A movie by its resolved name, or a pattern whose matches all are movies:
    /// the source makes a movie object, before it reads `len`
    /// (`JsonSkinObjectLoader.java:44-49`).
    Movie(Option<String>),
    Matched,
    File(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Load {
    Loads,
    Absent,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Removal {
    /// A numeric option not selected, or undeclared (`Skin.java:216-229`).
    Option,
    /// A condition static on play that is false (`Skin.java:204-213`).
    Static,
    /// No authored key (`SkinObject.java:577-578`).
    NoKeys,
    /// An image whose source provably does not load
    /// (`JsonSkinObjectLoader.java:42-98`, `SkinImage.java:95-117`).
    NoSource,
}

#[derive(Debug, Default)]
pub(super) struct Install {
    pub(super) removed: Option<Removal>,
    pub(super) gate: Option<String>,
    pub(super) elements: usize,
    pub(super) consumers: Vec<(u32, usize)>,
    pub(super) compiled: Vec<(u32, &'static str, u16)>,
    pub(super) certain: bool,
    pub(super) availability: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) enum Prepare {
    #[default]
    Open,
    Selector(Option<String>),
    JudgeOuter,
    JudgeGrade {
        slot: JudgeSlot,
        full_part: Option<bool>,
    },
    JudgeCombo,
}

impl Prepare {
    pub(super) fn before(&self) -> Result<Option<String>, Unsupported> {
        Ok(match self {
            Self::Open | Self::Selector(None) => None,
            Self::Selector(Some(src)) => Some(format!("({src}) >= 0")),
            Self::JudgeOuter => Some("on(judge)".to_owned()),
            Self::JudgeGrade { slot, full_part } => match (slot, full_part) {
                (_, Some(full)) => Some(selected(*slot, *full).to_owned()),
                (JudgeSlot::Perfect | JudgeSlot::PerfectAtMax, None) => {
                    return Err(Unsupported::Construct(
                        "a judge whose slot-6 texture the import cannot prove",
                    ));
                }
                (_, None) => Some(selected(*slot, false).to_owned()),
            },
            Self::JudgeCombo => {
                return Err(Unsupported::Construct(
                    "a judge combo's callback the program cannot gate",
                ));
            }
        })
    }

    fn after_a_judgment(&self) -> bool {
        matches!(
            self,
            Self::JudgeOuter | Self::JudgeGrade { .. } | Self::JudgeCombo
        )
    }
}

/// Whether grade slot `slot` is the one the judge shows, as the model's
/// judge selects it (`widget/judge.rs`, `SkinJudge.java:105-113`): the
/// latest judgment's grade, PERFECT at a full gauge the slot-6 part when
/// the source has one.
fn selected(slot: JudgeSlot, full_part: bool) -> &'static str {
    match slot {
        JudgeSlot::Perfect if full_part => "on(judge.perfect) && !on(gauge_max)",
        JudgeSlot::Perfect => "on(judge.perfect)",
        JudgeSlot::Great => "on(judge.great)",
        JudgeSlot::Good => "on(judge.good)",
        JudgeSlot::Bad => "on(judge.bad)",
        JudgeSlot::Poor => "on(judge.poor)",
        JudgeSlot::EmptyPoor => "on(judge.empty_poor)",
        JudgeSlot::PerfectAtMax => "on(judge.perfect) && on(gauge_max)",
    }
}

impl IndexProp {
    pub(super) fn non_negative(self) -> bool {
        matches!(
            self,
            Self::Null
                | Self::CoverEnabled
                | Self::LiftEnabled
                | Self::HiddenEnabled
                | Self::RandomOption
                | Self::FixHispeed
                | Self::AutoAdjust
                | Self::LaneJudge(_)
        )
    }
}

enum Static {
    Dynamic,
    /// Static, and its value is known at import: tapestry has no
    /// difficulty table or course (`BooleanPropertyFactory.java` at `0.8.9`:
    /// `table_song`, `:351-352`; `mode_course`,
    /// `:526-527`; the course stages, `:521-525`), so all are false; the
    /// BGA setting (`bgaoff`, `bgaon`, `:392-393`) is the session's.
    Known(bool),
    /// Static, read from the chart (`SongDataBooleanProperty`, `:251-265`,
    /// `:435-452`), which the play maps.
    Chart,
    Unmapped,
}

fn static_class(id: i32, bga: Bga) -> Static {
    if let Some(on) = ops::bga_setting(id, bga) {
        return Static::Known(on);
    }
    match id {
        ops::TABLE_SONG | ops::COURSE_MODE | 280..=283 | 289 => Static::Known(false),
        150..=155 | 170 | 171 | 176 | 177 | 180..=184 | 190 | 191 | 194 | 195 => Static::Chart,
        172..=175
        | 178
        | 179
        | 1177
        | 160..=164
        | 1160
        | 1161
        | 192
        | 193
        | 50
        | 51
        | 118
        | 119
        | 121
        | 125..=131
        | 1128..=1131 => Static::Unmapped,
        _ => Static::Dynamic,
    }
}

fn proven_timer(id: i32) -> Option<&'static str> {
    match id {
        40 => Some("ready"),
        41 => Some("play"),
        143 => Some("last_note"),
        _ => None,
    }
}

impl Cx<'_> {
    pub(super) fn install(
        &mut self,
        dst: &mut Dst,
        object: Option<(Object, u32)>,
    ) -> Result<(), ImportError> {
        self.install = Install {
            elements: self.elements.len(),
            ..Install::default()
        };
        self.prepare = Prepare::Open;
        self.sentinel_read = false;
        if self.kind != ScreenKind::Play {
            return Ok(());
        }
        let removal = self.removal(dst, object)?;
        self.install.certain = removal.is_none()
            && matches!(object, None | Some((Object::Judge | Object::Note, _)))
            && !self.undecided(dst);
        if removal.is_some() || self.inert(dst, object) {
            self.uncount_timer(&dst.timer);
            if removal.is_none() {
                let callables = dst.ops.iter().filter_map(|op| match op {
                    Op::Callable(id) => Some((*id, "op")),
                    Op::Id(_) | Op::Name(_) => None,
                });
                let props = [(&dst.draw, "draw"), (&dst.timer, "timer")]
                    .into_iter()
                    .filter_map(|(p, f)| match p {
                        Prop::Callable(id) => Some((*id, f)),
                        _ => None,
                    });
                for (id, field) in callables.chain(props).collect::<Vec<_>>() {
                    let why = Unsupported::Construct(INERT);
                    let role = super::policy::Role::Decorative;
                    self.consumed(
                        id,
                        field,
                        role,
                        (Disposition::Replaced(why), Some(why)),
                        (None, None),
                    );
                    #[cfg(feature = "dev-tools")]
                    self.unused(id, crate::lua::callback::Unused::Inert);
                }
                dst.ops.clear();
                dst.draw = Prop::Null;
                dst.timer = Prop::Null;
            }
        } else {
            self.count_timer_site(&dst.timer);
        }
        self.install.removed = removal;
        Ok(())
    }

    /// Whether `dst` is a judge's or the notes' with no authored key: its
    /// constructor's key keeps the object, and its `op`, `draw` and
    /// `timer`, installed only with an authored key
    /// (`JSONSkinLoader.java:427-463`), are inert
    /// (`play/SkinJudge.java:55`, `play/SkinNote.java:32`).
    fn inert(&self, dst: &Dst, object: Option<(Object, u32)>) -> bool {
        dst.keys.is_empty() && matches!(object, Some((Object::Judge | Object::Note, _)))
    }

    fn undecided(&self, dst: &Dst) -> bool {
        let numeric = dst.ops.iter().filter_map(|op| match op {
            Op::Id(n) => Some(*n),
            Op::Name(_) | Op::Callable(_) => None,
        });
        let named = dst
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Name(s) => ops::resolve_name(s).map(|(id, _)| id),
                Op::Id(_) | Op::Callable(_) => None,
            })
            .chain(match &dst.draw {
                Prop::Name(s) => ops::resolve_name(s).map(|(id, _)| id),
                Prop::Id(n) => Some(*n),
                Prop::Null | Prop::Callable(_) => None,
            });
        numeric
            .chain(named)
            .filter_map(|n| i32::try_from(n.unsigned_abs()).ok())
            .any(|id| {
                ops::is_builtin(id) && matches!(static_class(id, self.config.bga), Static::Unmapped)
            })
    }

    fn uncount_timer(&mut self, timer: &Prop) {
        if let Prop::Callable(id) = *timer
            && let Some((_, inst)) = self.callable_at(id).filter(|&(_, i)| i != NONE)
        {
            *self.removed_refs.entry(inst).or_default() += 1;
        }
    }

    fn removal(
        &mut self,
        dst: &Dst,
        object: Option<(Object, u32)>,
    ) -> Result<Option<Removal>, ImportError> {
        if dst.keys.is_empty() {
            return Ok((!self.inert(dst, object)).then_some(Removal::NoKeys));
        }
        let mut gate: Vec<String> = Vec::new();
        let stat = |id: i32, negative: bool, gate: &mut Vec<String>| {
            match static_class(id, self.config.bga) {
                Static::Known(v) if v == negative => return true,
                Static::Chart => {
                    if let Cond::Expr { src, .. } = ops::numeric(
                        if negative { -id } else { id },
                        &self.items,
                        self.config.bga,
                    ) {
                        gate.push(src);
                    }
                }
                Static::Known(_) | Static::Dynamic | Static::Unmapped => {}
            }
            false
        };
        for op in &dst.ops {
            let (id, negative) = match op {
                Op::Id(0) | Op::Callable(_) => continue,
                Op::Id(n) => {
                    let id = i32::try_from(n.unsigned_abs()).unwrap_or(i32::MAX);
                    if !ops::is_builtin(id) {
                        if self.items.get(&id) != Some(&(*n > 0)) {
                            return Ok(Some(Removal::Option));
                        }
                        continue;
                    }
                    (id, *n < 0)
                }
                Op::Name(s) => match ops::resolve_name(s) {
                    Some(p) => p,
                    None => continue,
                },
            };
            if stat(id, negative, &mut gate) {
                return Ok(Some(Removal::Static));
            }
        }
        let draw = match &dst.draw {
            Prop::Id(n) => i32::try_from(n.unsigned_abs())
                .ok()
                .filter(|&id| ops::is_builtin(id))
                .map(|id| (id, *n < 0)),
            Prop::Name(s) => ops::resolve_name(s),
            Prop::Null | Prop::Callable(_) => None,
        };
        if let Some((id, negative)) = draw
            && stat(id, negative, &mut gate)
        {
            return Ok(Some(Removal::Static));
        }
        if let Some((object, rec)) = object
            && self.no_source(object, rec, dst.span)?
        {
            return Ok(Some(Removal::NoSource));
        }
        self.install.gate = (!gate.is_empty()).then(|| {
            gate.iter()
                .map(|g| format!("({g})"))
                .collect::<Vec<_>>()
                .join(" && ")
        });
        Ok(None)
    }

    fn no_source(
        &mut self,
        object: Object,
        rec: u32,
        at: super::Span,
    ) -> Result<bool, ImportError> {
        match object {
            Object::Image => {
                match self.resolve_source(rec, at)? {
                    Resolved::Absent => return Ok(true),
                    Resolved::Movie(_) | Resolved::Matched => return Ok(false),
                    Resolved::File(_) => {}
                }
                let [len, divx, divy] = self.def.fields(rec, ["len", "divx", "divy"]);
                let len = self.int_or(len, "len", 0)?;
                if len > 1 {
                    let div = |v: i32| u64::try_from(v).ok().filter(|&d| d > 0).unwrap_or(1);
                    let frames =
                        div(self.int_or(divx, "divx", 1)?) * div(self.int_or(divy, "divy", 1)?);
                    if frames / u64::try_from(len).unwrap_or(1) == 0 {
                        return Ok(true);
                    }
                }
                Ok(self.texture(rec, false, at)? == Load::Absent)
            }
            Object::ImageSet => {
                let [images] = self.def.fields(rec, ["images"]);
                let Some(list) = images.filter(|&l| self.def.arena.is_array(l)) else {
                    return Ok(false);
                };
                let n = self.def.arena.children(list).count();
                let used = usize::try_from(self.budget.usage.choice_refs).unwrap_or(usize::MAX);
                if n > skin_model::MAX_IMAGE_CHOICE_REFS.saturating_sub(used) {
                    return Ok(false);
                }
                let items: Vec<u32> = self.def.arena.children(list).collect();
                for item in items {
                    let Some(name) = self.def.string(item, "images")? else {
                        continue;
                    };
                    let Some(img) = self.image_rec(&name)? else {
                        continue;
                    };
                    // An entry is a hole when its texture is absent, a movie
                    // included (`JsonSkinObjectLoader.java:80-85`).
                    if self.texture(img, false, at)? != Load::Absent {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn resolve_source(&mut self, rec: u32, at: super::Span) -> Result<Resolved, ImportError> {
        let [src] = self.def.fields(rec, ["src"]);
        let src = self.opt_string(src, "src")?;
        let Some(source) = self.source_rec(src.as_deref())? else {
            return Ok(Resolved::Absent);
        };
        let Some(path) = self.source_path(source)? else {
            return Ok(Resolved::Absent);
        };
        self.resolve_path(&path, at)
    }

    pub(super) fn resolve_path(
        &mut self,
        path: &str,
        at: super::Span,
    ) -> Result<Resolved, ImportError> {
        use super::asset::{self, Path};
        Ok(match self.choices.substitute(path) {
            Path::Missing => Resolved::Absent,
            Path::File(p) if asset::is_movie(&p) => {
                Resolved::Movie(Some(asset::resolve(&self.entry_dir, &p)))
            }
            Path::File(p) => Resolved::File(asset::resolve(&self.entry_dir, &p)),
            Path::Glob if asset::is_movie(path) => Resolved::Movie(None),
            Path::Glob => match self.glob_matches(path, at)? {
                Some(false) => Resolved::Absent,
                Some(true) | None => Resolved::Matched,
            },
        })
    }

    /// Whether some file matches pattern `path` as the source picks one
    /// (`SkinLoader.java:107-127`): a name in its folder ending, lowercased,
    /// with the tail after its last `*` (its `|` part dropped).
    fn glob_matches(&mut self, path: &str, at: super::Span) -> Result<Option<bool>, ImportError> {
        let Some(star) = path.rfind('*') else {
            return Ok(None);
        };
        let mut tail = path.get(star + 1..).unwrap_or("").to_owned();
        if let Some(bar) = path.find('|') {
            let head = path.get(star + 1..bar).unwrap_or("");
            let rest = path
                .rfind('|')
                .and_then(|b| path.get(b + 1..))
                .unwrap_or("");
            tail = format!("{head}{rest}");
        }
        let folder = path
            .get(..path.get(..star).and_then(|h| h.rfind('/')).unwrap_or(0))
            .unwrap_or("");
        let dir = super::asset::resolve(&self.entry_dir, folder);
        if !self.listings.contains_key(&dir) {
            let remaining = crate::limits::MAX_LIST_ENTRIES.saturating_sub(self.def.run.entries);
            let listed = match self.def.root().list(&dir, remaining) {
                Ok(listing) => {
                    self.def.run.entries += listing.enumerated;
                    let skipped = listing.enumerated > listing.entries.len();
                    Some((
                        listing.entries.into_iter().map(|e| e.name).collect(),
                        skipped,
                    ))
                }
                Err(skin_model::RootError::Missing | skin_model::RootError::NotAFolder) => {
                    Some((Vec::new(), false))
                }
                Err(skin_model::RootError::TooManyEntries { .. }) => {
                    return Err(ImportError::Input {
                        at: Some(self.loc(at)),
                        limit: crate::error::InputLimit::ListEntries,
                    });
                }
                Err(_) => None,
            };
            self.listings.insert(dir.clone(), listed);
        }
        Ok(match self.listings.get(&dir) {
            Some(Some((names, skipped))) => {
                let found = names.iter().any(|n| n.to_lowercase().ends_with(&tail));
                if found || !*skipped {
                    Some(found)
                } else {
                    None
                }
            }
            Some(None) | None => None,
        })
    }

    pub(super) fn texture(
        &mut self,
        rec: u32,
        decode: bool,
        at: super::Span,
    ) -> Result<Load, ImportError> {
        let (name, movie) = match self.resolve_source(rec, at)? {
            Resolved::Absent => return Ok(Load::Absent),
            Resolved::Matched | Resolved::Movie(None) => return Ok(Load::Unknown),
            Resolved::File(_) | Resolved::Movie(_) if !decode => return Ok(Load::Unknown),
            Resolved::File(name) => (name, false),
            Resolved::Movie(Some(name)) => (name, true),
        };
        let def = skin_model::FileDef {
            path: name,
            hi: None,
        };
        let admitted = self
            .assets
            .admit(&mut self.budget, def)
            .map_err(|l| self.limit(at, l))?;
        Ok(match admitted {
            Err(super::asset::Failed::File { refused: false }) => Load::Absent,
            _ if movie => Load::Unknown,
            Err(_) => Load::Unknown,
            Ok(file) => {
                let def = &*self.def;
                match self.assets.validate(file, &|| def.is_cancelled()) {
                    Ok(()) => Load::Loads,
                    Err(super::asset::Invalid::Fails) => Load::Absent,
                    Err(super::asset::Invalid::Refused) => Load::Unknown,
                    Err(super::asset::Invalid::Cancelled) => {
                        return Err(crate::resolve::Definition::cancellation(Some(self.loc(at))));
                    }
                }
            }
        })
    }

    pub(super) fn installed(&mut self) {
        let retained = self.elements.len() > self.install.elements || self.install.certain;
        let why = if !retained && self.install.removed.is_none() {
            Some(ScheduleWhy::MayBeRemoved)
        } else if self.install.availability {
            Some(ScheduleWhy::Availability)
        } else {
            None
        };
        for (id, field, k) in std::mem::take(&mut self.install.compiled) {
            if let Some(why) = why {
                let at = self.arena_span(id);
                self.schedule
                    .push((k, at, NoteKind::Schedule { field, why }));
            }
        }
        if retained {
            return;
        }
        for (inst, at) in std::mem::take(&mut self.install.consumers) {
            if let Some(c) = self
                .slot_roots
                .get_mut(&inst)
                .and_then(|r| r.consumers.get_mut(at))
            {
                c.kept = false;
            }
        }
    }

    pub(super) fn prepare_gate(&self) -> Result<Vec<String>, Unsupported> {
        if self.sentinel_read && !self.prepare.after_a_judgment() {
            return Err(Unsupported::Construct(
                "a program callback behind a pre-judgment sentinel",
            ));
        }
        Ok(self
            .install
            .gate
            .iter()
            .cloned()
            .chain(self.prepare.before()?)
            .collect())
    }

    pub(super) fn slider_gate(
        &self,
        c: &Common,
        timer: &Prop,
    ) -> Result<(Option<String>, Option<u16>), Unsupported> {
        let held =
            c.track.end == skin_model::End::Hold && c.track.keys.first().is_some_and(|k| k.at == 0);
        if !held {
            return Err(Unsupported::Construct(
                "a slider value whose keys need the source's prepare clock",
            ));
        }
        let mut conds = c.conds.clone();
        match *timer {
            Prop::Null => {}
            Prop::Id(n) if n < 0 => {}
            Prop::Id(n) => match proven_timer(n) {
                Some(t) => conds.push(format!("on({t})")),
                None => {
                    return Err(Unsupported::Construct(
                        "a slider value on a timer the program cannot gate",
                    ));
                }
            },
            Prop::Name(_) | Prop::Callable(_) => {
                return Err(Unsupported::Construct(
                    "a slider value on a timer the program cannot gate",
                ));
            }
        }
        self.gating(&conds, true)
    }

    pub(super) fn schedule_notes(&mut self, never: &std::collections::HashSet<u16>) {
        for (k, at, note) in std::mem::take(&mut self.schedule) {
            if !never.contains(&k) {
                self.note(Some(at), Severity::Deviation, note);
            }
        }
    }

    pub(super) fn read_sentinel(&mut self, read: bool) {
        self.sentinel_read |= read;
    }
}
