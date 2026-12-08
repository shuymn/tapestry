use std::collections::HashMap;

use skin_model::{
    AdmitError, BitmapFontError, Charge, FileDef, Filter, FntAdmitError, FntError, FntFileError,
    FntLimit, FontAdmitError, FontDef, FontError, ImageDef, ImageError, MAX_PATH_BYTES, Refused,
    Root, Sheet, SheetBuilder, SolidImageDef, TexelCap, Unbanded, cell_fits_page,
};

use super::Config;
use super::budget::{Budget, ImportLimit};
use super::report::{FileChoice, NoteFallback, Rule};
use crate::header::Header;

const MOVIES: [&str; 8] = [
    ".mp4", ".m4v", ".wmv", ".webm", ".mpg", ".mpeg", ".m1v", ".m2v",
];
const AVI: &str = ".avi";

pub(crate) fn choose(
    candidates: &[String],
    name: Option<&str>,
    def: Option<&str>,
    config: &Config,
) -> (Option<usize>, Rule, bool) {
    if let Some(chosen) = name.and_then(|n| config.files.get(n))
        && let Some(i) = candidates.iter().position(|c| c == chosen)
    {
        return (Some(i), Rule::Configured, false);
    }
    if let Some(def) = def {
        let matches = |c: &String| {
            c.eq_ignore_ascii_case(def)
                || c.rsplit_once('.')
                    .is_some_and(|(stem, _)| stem.eq_ignore_ascii_case(def))
        };
        let mut hits = candidates.iter().enumerate().filter(|(_, c)| matches(c));
        if let Some((i, _)) = hits.next() {
            return (Some(i), Rule::Default, hits.next().is_some());
        }
    }
    if candidates.is_empty() {
        (None, Rule::None, false)
    } else {
        (Some(0), Rule::First, false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Path {
    File(String),
    Missing,
    Glob,
}

#[derive(Debug, Default)]
pub(crate) struct Choices {
    prefixes: Vec<(String, Option<String>)>,
}

impl Choices {
    pub(crate) fn new(header: &Header, config: &Config, out: &mut Vec<FileChoice>) -> Self {
        let mut prefixes = Vec::with_capacity(header.files.len());
        for (choice, spec) in (0_u16..).zip(&header.files) {
            let (pick, rule, ambiguous) = choose(
                &spec.candidates,
                spec.name.as_deref(),
                spec.def.as_deref(),
                config,
            );
            out.push(FileChoice {
                choice,
                candidate: pick.and_then(|i| u16::try_from(i).ok()),
                rule,
                ambiguous,
            });
            if let Some(path) = &spec.path {
                let chosen = pick.and_then(|i| spec.candidates.get(i)).cloned();
                prefixes.push((path.clone(), chosen));
            }
        }
        Self { prefixes }
    }

    pub(crate) fn substitute(&self, path: &str) -> Path {
        for (prefix, chosen) in &self.prefixes {
            if let Some(foot) = path.strip_prefix(prefix.as_str()) {
                let Some(chosen) = chosen else {
                    return Path::Missing;
                };
                let head = path.rfind('*').map_or("", |i| path.get(..i).unwrap_or(""));
                return Path::File(format!("{head}{chosen}{foot}"));
            }
        }
        if path.contains('*') {
            Path::Glob
        } else {
            Path::File(path.to_owned())
        }
    }
}

pub(crate) fn is_movie(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    MOVIES.iter().chain([&AVI]).any(|ext| lower.ends_with(ext))
}

pub(crate) fn resolve(dir: &str, name: &str) -> String {
    if Root::check_name(name).is_err() {
        return name.to_owned();
    }
    let joined = if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    };
    Root::normalise(&joined).unwrap_or(joined)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Invalid {
    Fails,
    Refused,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Limit(ImportLimit),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failed {
    Name,
    File { refused: bool },
}

type FileFailure = (bool, Option<ImageError>);

fn refused(e: &ImageError) -> bool {
    matches!(
        e,
        ImageError::Decode {
            source: image::ImageError::Limits(_),
            ..
        } | ImageError::DecoderLimit { .. }
            | ImageError::PathRejected { .. }
            | ImageError::PathEscapes { .. }
            | ImageError::FileTooLarge { .. }
            | ImageError::TotalBytesTooLarge { .. }
            | ImageError::HeaderTooLarge { .. }
            | ImageError::Unsupported { .. }
            | ImageError::TooWide { .. }
            | ImageError::TooManyTexels { .. }
            | ImageError::TotalTooLarge { .. }
    )
}

fn cap(e: &ImageError) -> Option<&'static str> {
    Some(match e {
        ImageError::TooWide { .. } => "per-file side",
        ImageError::TooManyTexels { cap, .. } => match cap {
            TexelCap::Banded => "banded texel",
            TexelCap::FullDecode(Unbanded::Format) => "full-decode texel",
            TexelCap::FullDecode(Unbanded::Interlaced) => "interlaced texel",
            TexelCap::FullDecode(Unbanded::Animated) => "animated texel",
        },
        ImageError::FileTooLarge { .. } => "per-file byte",
        ImageError::HeaderTooLarge { .. } => "header byte",
        ImageError::Decode {
            source: image::ImageError::Limits(_),
            ..
        }
        | ImageError::DecoderLimit { .. } => "decoder allocation",
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Font {
    File(u16),
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FntFailure {
    Missing,
    Refused,
    Fnt(FntError),
}

pub(crate) type ImageKey = (u32, bool, [u32; 2], bool, [u32; 2]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Axis {
    Cols,
    Rows,
}

impl Axis {
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Cols => 0,
            Self::Rows => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Crop {
    pub(crate) axis: Axis,
    pub(crate) at: u32,
    pub(crate) len: u32,
}

#[derive(Debug)]
pub(crate) enum NotAdded {
    CellTooLarge { w: u32, h: u32 },
    Image(ImageError),
}

pub(crate) const FALLBACK_SIZE: [u32; 2] = [32, 8];

pub(crate) const SYSTEM_SIZE: [u32; 2] = [1, 1];

fn solid_limit(e: ImageError) -> ImportLimit {
    match e {
        ImageError::TooManyImages { .. } => ImportLimit::Images,
        ImageError::TooManySkinFrames => ImportLimit::Frames,
        _ => ImportLimit::FileTotals,
    }
}

pub(crate) struct Assets {
    builder: SheetBuilder,
    files: HashMap<(String, Option<String>), Result<u32, FileFailure>>,
    bases: HashMap<ImageKey, (ImageDef, [u32; 2])>,
    images: HashMap<(ImageKey, Option<Crop>), (u32, [u32; 2])>,
    fonts: HashMap<String, Font>,
    fnt_files: HashMap<String, Result<u16, FntFailure>>,
    bitmap_fonts: HashMap<u32, (Result<u32, FntFailure>, Option<FntFailure>)>,
    note_fallbacks: [Option<u32>; 3],
    systems: HashMap<([u8; 4], bool), u32>,
    chip_grids: HashMap<[u8; 2], u32>,
    validated: HashMap<u32, Result<(), Invalid>>,
}

#[cfg(test)]
thread_local! {
    pub(crate) static ADMITS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    pub(crate) static VALIDATIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    pub(crate) static CANCEL_AFTER: std::cell::RefCell<Option<crate::lua::Cancel>> =
        const { std::cell::RefCell::new(None) };
}

impl Assets {
    pub(crate) fn new(root: &Root) -> Self {
        Self {
            builder: SheetBuilder::new(root),
            files: HashMap::new(),
            bases: HashMap::new(),
            images: HashMap::new(),
            fonts: HashMap::new(),
            fnt_files: HashMap::new(),
            bitmap_fonts: HashMap::new(),
            note_fallbacks: [None; 3],
            systems: HashMap::new(),
            chip_grids: HashMap::new(),
            validated: HashMap::new(),
        }
    }

    pub(crate) fn chip_grid(
        &mut self,
        budget: &mut Budget,
        lit: [u8; 2],
    ) -> Result<u32, ImportLimit> {
        if let Some(&i) = self.chip_grids.get(&lit) {
            return Ok(i);
        }
        budget.image(1)?;
        let cell = u32::from(skin_model::GRID_CELL);
        let def = SolidImageDef {
            size: [cell, cell * skin_model::CHIP_GRID_CELLS],
            color: [255; 4],
            filter: Filter::NearestBase,
            grid: Some(lit),
        };
        let i = self.builder.add_solid_image(def).map_err(solid_limit)?;
        self.chip_grids.insert(lit, i);
        Ok(i)
    }

    pub(crate) fn note_fallback(
        &mut self,
        budget: &mut Budget,
        paint: NoteFallback,
    ) -> Result<u32, ImportLimit> {
        let (slot, color) = match paint {
            NoteFallback::Tap => (0, [255, 255, 255, 255]),
            NoteFallback::Long => (1, [255, 255, 0, 255]),
            NoteFallback::Mine => (2, [255, 0, 0, 255]),
        };
        if let Some(&Some(i)) = self.note_fallbacks.get(slot) {
            return Ok(i);
        }
        budget.image(1)?;
        let def = SolidImageDef {
            size: FALLBACK_SIZE,
            color,
            filter: Filter::Nearest,
            grid: None,
        };
        let i = self.builder.add_solid_image(def).map_err(solid_limit)?;
        if let Some(cached) = self.note_fallbacks.get_mut(slot) {
            *cached = Some(i);
        }
        Ok(i)
    }

    pub(crate) fn system(&self, color: [u8; 4], filter: Filter) -> Option<u32> {
        self.systems
            .get(&(color, filter == Filter::Linear))
            .copied()
    }

    pub(crate) fn add_system(
        &mut self,
        color: [u8; 4],
        filter: Filter,
    ) -> Result<u32, ImportLimit> {
        let def = SolidImageDef {
            size: SYSTEM_SIZE,
            color,
            filter,
            grid: None,
        };
        let i = self.builder.add_solid_image(def).map_err(solid_limit)?;
        self.systems.insert((color, filter == Filter::Linear), i);
        Ok(i)
    }

    pub(crate) fn admit(
        &mut self,
        budget: &mut Budget,
        def: FileDef,
    ) -> Result<Result<u32, Failed>, ImportLimit> {
        let key = (def.path, def.hi);
        if let Some(r) = self.files.get(&key) {
            return Ok(r
                .as_ref()
                .copied()
                .map_err(|&(refused, _)| Failed::File { refused }));
        }
        budget.file_attempt()?;
        let names = std::iter::once(&key.0).chain(key.1.as_ref());
        if names
            .into_iter()
            .any(|n| n.len() > MAX_PATH_BYTES || Root::check_name(n).is_err())
        {
            return Ok(Err(Failed::Name));
        }
        #[cfg(test)]
        ADMITS.with(|n| n.set(n.get() + 1));
        #[cfg(test)]
        super::trace(super::Event::Admit);
        let def = FileDef {
            path: key.0.clone(),
            hi: key.1.clone(),
        };
        let (result, entry) = match self.builder.admit_file(def) {
            Ok(i) => {
                budget.usage.files = budget.usage.files.saturating_add(1);
                (Ok(i), Ok(i))
            }
            Err(AdmitError::Limit(ImageError::TooManyFiles { .. })) => {
                return Err(ImportLimit::FileAttempts);
            }
            Err(AdmitError::Limit(_)) => return Err(ImportLimit::FileTotals),
            Err(AdmitError::File(e)) => {
                let refused = refused(&e);
                (Err(Failed::File { refused }), Err((refused, Some(e))))
            }
        };
        self.files.insert(key, entry);
        Ok(result)
    }

    pub(crate) fn validate(&mut self, file: u32, cancel: &dyn Fn() -> bool) -> Result<(), Invalid> {
        if let Some(&v) = self.validated.get(&file) {
            return if cancel() { Err(Invalid::Cancelled) } else { v };
        }
        #[cfg(test)]
        VALIDATIONS.with(|n| n.set(n.get() + 1));
        let v = match self.builder.validate_file(file, cancel) {
            Ok(()) => Ok(()),
            Err(None) => return Err(Invalid::Cancelled),
            Err(Some(e)) if refused(&e) => Err(Invalid::Refused),
            Err(Some(_)) => Err(Invalid::Fails),
        };
        #[cfg(test)]
        if let Some(c) = CANCEL_AFTER.with(|c| c.borrow_mut().take()) {
            c.cancel();
        }
        self.validated.insert(file, v);
        v
    }

    pub(crate) fn take_error(&mut self, path: &str) -> Option<ImageError> {
        let key = (path.to_owned(), None);
        match self.files.get_mut(&key) {
            Some(Err((_, e))) => e.take(),
            _ => None,
        }
    }

    pub(crate) fn failed_cap(&self, path: &str) -> Option<&'static str> {
        let key = (path.to_owned(), None);
        match self.files.get(&key) {
            Some(Err((_, Some(e)))) => cap(e),
            _ => None,
        }
    }

    pub(crate) fn file_dims(&self, file: u32) -> Option<[u32; 2]> {
        self.builder.file_dims(file)
    }

    pub(crate) fn image(&self, key: ImageKey, crop: Option<Crop>) -> Option<(u32, [u32; 2])> {
        self.images.get(&(key, crop)).copied()
    }

    pub(crate) fn base(&self, key: ImageKey) -> Option<(ImageDef, [u32; 2])> {
        self.bases.get(&key).copied()
    }

    pub(crate) fn check_image(&self, def: &ImageDef) -> Result<(), NotAdded> {
        let [w, h] = self.builder.check_image(def).map_err(NotAdded::Image)?;
        if cell_fits_page([w, h]) {
            Ok(())
        } else {
            Err(NotAdded::CellTooLarge { w, h })
        }
    }

    pub(crate) fn add_image(
        &mut self,
        key: ImageKey,
        crop: Option<Crop>,
        def: ImageDef,
        cell: [u32; 2],
    ) -> Result<(u32, [u32; 2]), NotAdded> {
        let (added, added_cell) = match (crop, def.rect) {
            (Some(Crop { axis, at, len }), Some(rect)) => {
                let i = axis.index();
                let extent = self.file_dims(def.file).map_or(0, |d| d[i]);
                let mut cut = rect;
                let mut added_cell = cell;
                (cut[i], cut[i + 2]) = if extent > 0 && at >= extent {
                    (extent - 1, 1)
                } else {
                    (at, len)
                };
                added_cell[i] = len;
                (
                    ImageDef {
                        rect: Some(cut),
                        ..def
                    },
                    added_cell,
                )
            }
            _ => (def, cell),
        };
        self.check_image(&added)?;
        let i = self.builder.add_image(added).map_err(NotAdded::Image)?;
        self.bases.insert(key, (def, cell));
        self.images.insert((key, crop), (i, added_cell));
        Ok((i, added_cell))
    }

    pub(crate) fn font(&mut self, budget: &mut Budget, path: &str) -> Result<Font, ImportLimit> {
        if let Some(&f) = self.fonts.get(path) {
            return Ok(f);
        }
        let font = match self.builder.admit_font(FontDef {
            path: path.to_owned(),
        }) {
            Ok(i) => {
                budget.usage.fonts = budget.usage.fonts.saturating_add(1);
                Font::File(i)
            }
            Err(FontAdmitError::Limit(_)) => return Err(ImportLimit::Fonts),
            Err(FontAdmitError::File(_)) => Font::Failed,
        };
        self.fonts.insert(path.to_owned(), font);
        Ok(font)
    }

    pub(crate) fn fnt_file(
        &mut self,
        budget: &mut Budget,
        name: &str,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Result<u16, FntFailure>, Stop> {
        if let Some(&r) = self.fnt_files.get(name) {
            return Ok(r);
        }
        let files = self.builder.file_count();
        let admitted = self.builder.admit_fnt(
            name,
            &mut |c| budget.fnt_charge(c).map_err(|_| Refused),
            cancel,
        );
        let (glyphs, kernings) = self.builder.fnt_totals();
        budget.usage.glyphs = u32::try_from(glyphs).unwrap_or(u32::MAX);
        budget.usage.kernings = u32::try_from(kernings).unwrap_or(u32::MAX);
        let result = match admitted {
            Ok(i) => {
                budget.usage.fonts = budget.usage.fonts.saturating_add(1);
                let pages = self.builder.file_count().saturating_sub(files);
                budget.usage.files = budget
                    .usage
                    .files
                    .saturating_add(u32::try_from(pages).unwrap_or(u32::MAX));
                Ok(i)
            }
            Err(FntAdmitError::Cancelled) => return Err(Stop::Cancelled),
            Err(FntAdmitError::Limit(l)) => {
                return Err(Stop::Limit(match l {
                    FntLimit::Charge(c) => match c {
                        Charge::FileAttempt => ImportLimit::FileAttempts,
                        Charge::Image => ImportLimit::Images,
                        Charge::Frames(_) => ImportLimit::Frames,
                        Charge::FontBytes(_) => ImportLimit::Fonts,
                        Charge::ImageBytes { .. } => ImportLimit::FileTotals,
                    },
                    FntLimit::Attempts => ImportLimit::FileAttempts,
                    FntLimit::Fonts | FntLimit::FontBytes => ImportLimit::Fonts,
                    FntLimit::ImageBytes | FntLimit::Texels => ImportLimit::FileTotals,
                    FntLimit::Images => ImportLimit::Images,
                    FntLimit::Frames => ImportLimit::Frames,
                    FntLimit::Glyphs => ImportLimit::Glyphs,
                    FntLimit::Kernings => ImportLimit::Kernings,
                }));
            }
            Err(FntAdmitError::File(FntFileError::Font(
                FontError::PathRejected { .. }
                | FontError::PathEscapes { .. }
                | FontError::TooLarge { .. },
            ))) => Err(FntFailure::Refused),
            Err(FntAdmitError::File(e)) => {
                Err(e.fnt().map_or(FntFailure::Missing, FntFailure::Fnt))
            }
        };
        self.fnt_files.insert(name.to_owned(), result);
        Ok(result)
    }

    pub(crate) fn bitmap_font(
        &self,
        rec: u32,
    ) -> Option<(Result<u32, FntFailure>, Option<FntFailure>)> {
        self.bitmap_fonts.get(&rec).copied()
    }

    pub(crate) fn add_bitmap_font(
        &mut self,
        rec: u32,
        files: Result<(u16, &[u16]), FntFailure>,
        lost: Option<FntFailure>,
    ) -> Result<Result<u32, FntFailure>, ImportLimit> {
        let outcome = match files {
            Ok((primary, fallbacks)) => match self.builder.add_bitmap_font(primary, fallbacks) {
                Ok(i) => Ok(i),
                Err(BitmapFontError::UnknownFile) => Err(FntFailure::Missing),
                Err(BitmapFontError::TooManyFonts | BitmapFontError::TooManyFallbacks) => {
                    return Err(ImportLimit::Fonts);
                }
            },
            Err(f) => Err(f),
        };
        self.bitmap_fonts.insert(rec, (outcome, lost));
        Ok(outcome)
    }

    pub(crate) fn add_movie(&mut self, name: &str) -> Result<u8, skin_model::movie::MovieRefusal> {
        self.builder.add_movie(name)
    }

    pub(crate) fn finish(self) -> Sheet {
        self.builder.finish()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn choice_rules_in_order() {
        let mut config = Config::default();
        let c = names(&["Dark.png", "dark", "light.png"]);
        assert_eq!(
            choose(&c, Some("bg"), Some("DARK"), &config),
            (Some(0), Rule::Default, true)
        );
        config.files = BTreeMap::from([("bg".to_owned(), "light.png".to_owned())]);
        assert_eq!(
            choose(&c, Some("bg"), Some("dark"), &config),
            (Some(2), Rule::Configured, false)
        );
        config.files = BTreeMap::from([("bg".to_owned(), "Random".to_owned())]);
        assert_eq!(
            choose(&c, Some("bg"), Some("none"), &config),
            (Some(0), Rule::First, false)
        );
        assert_eq!(
            choose(&[], Some("bg"), None, &config),
            (None, Rule::None, false)
        );
    }

    fn png(dir: &std::path::Path, name: &str, w: u32, h: u32) {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        let mut enc = png::Encoder::new(file, w, h);
        enc.set_color(png::ColorType::Rgba);
        let mut out = enc.write_header().unwrap();
        out.write_image_data(&vec![255; (w * h * 4) as usize])
            .unwrap();
    }

    #[test]
    fn a_bitmap_page_past_the_image_budget_stops_before_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let two = "info face=\"t\" size=8 padding=0,0,0,0\n\
                   common lineHeight=8 base=6 scaleW=4 scaleH=4 pages=2\n\
                   page id=0 file=\"a.png\"\npage id=1 file=\"b.png\"\n\
                   char id=65 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=1 page=1\n";
        std::fs::write(dir.path().join("p.fnt"), two).unwrap();
        png(dir.path(), "a.png", 4, 4);
        png(dir.path(), "b.png", 4, 4);
        let mut assets = Assets::new(&Root::new(dir.path()).unwrap());
        let mut budget = Budget::default();
        budget.usage.images = u32::try_from(skin_model::MAX_IMAGES - 1).unwrap();
        assert_eq!(
            assets.fnt_file(&mut budget, "p.fnt", &|| false),
            Err(Stop::Limit(ImportLimit::Images))
        );
        assert_eq!(budget.usage.file_attempts, 3);
        assert_eq!(budget.usage.images as usize, skin_model::MAX_IMAGES);
        assert_eq!(budget.usage.frames, 1);
        assert_eq!(budget.usage.fonts, 0);
        let mut budget = Budget::default();
        let mut assets = Assets::new(&Root::new(dir.path()).unwrap());
        assert_eq!(assets.fnt_file(&mut budget, "p.fnt", &|| false), Ok(Ok(0)));
        assert_eq!(assets.fnt_file(&mut budget, "p.fnt", &|| false), Ok(Ok(0)));
        assert_eq!((budget.usage.images, budget.usage.file_attempts), (2, 3));
        assert_eq!((budget.usage.fonts, budget.usage.glyphs), (1, 2));
    }

    #[test]
    fn a_cancel_while_a_file_is_validated_stops_and_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        png(dir.path(), "a.png", 4, 4);
        let mut assets = Assets::new(&Root::new(dir.path()).unwrap());
        let mut budget = Budget::default();
        let def = FileDef {
            path: "a.png".to_owned(),
            hi: None,
        };
        let Ok(Ok(file)) = assets.admit(&mut budget, def) else {
            panic!("a.png is admitted");
        };
        assert_eq!(assets.validate(file, &|| true), Err(Invalid::Cancelled));
        assert_eq!(assets.validate(file, &|| false), Ok(()));
        VALIDATIONS.with(|n| n.set(0));
        assert_eq!(assets.validate(file, &|| false), Ok(()));
        assert_eq!(assets.validate(file, &|| true), Err(Invalid::Cancelled));
        assert_eq!(VALIDATIONS.with(std::cell::Cell::get), 0);
    }

    #[test]
    fn a_cancel_while_pages_are_validated_stops_and_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let one = "info face=\"t\" size=8 padding=0,0,0,0\n\
                   common lineHeight=8 base=6 scaleW=4 scaleH=4 pages=1\n\
                   page id=0 file=\"a.png\"\n\
                   char id=65 x=0 y=0 width=1 height=1 xoffset=0 yoffset=0 xadvance=1 page=0\n";
        std::fs::write(dir.path().join("p.fnt"), one).unwrap();
        png(dir.path(), "a.png", 4, 4);
        let mut assets = Assets::new(&Root::new(dir.path()).unwrap());
        let mut budget = Budget::default();
        assert_eq!(
            assets.fnt_file(&mut budget, "p.fnt", &|| true),
            Err(Stop::Cancelled)
        );
        assert_eq!(assets.fnt_file(&mut budget, "p.fnt", &|| false), Ok(Ok(0)));
    }

    #[test]
    fn a_fallback_is_charged_once_and_shared() {
        let dir = tempfile::tempdir().unwrap();
        let mut assets = Assets::new(&Root::new(dir.path()).unwrap());
        let mut budget = Budget::default();
        budget.usage.images = u32::try_from(skin_model::MAX_IMAGES - 1).unwrap();
        assert_eq!(assets.note_fallback(&mut budget, NoteFallback::Tap), Ok(0));
        assert_eq!(budget.usage.frames, 1);
        assert_eq!(
            assets.note_fallback(&mut budget, NoteFallback::Long),
            Err(ImportLimit::Images)
        );
        let charged = budget.usage;
        assert_eq!(assets.note_fallback(&mut budget, NoteFallback::Tap), Ok(0));
        assert_eq!(budget.usage, charged);
        let mut budget = Budget::default();
        budget.usage.frames = u32::try_from(skin_model::MAX_SKIN_FRAMES).unwrap();
        assert_eq!(
            assets.note_fallback(&mut budget, NoteFallback::Mine),
            Err(ImportLimit::Frames)
        );
        assert_eq!(assets.note_fallback(&mut budget, NoteFallback::Tap), Ok(0));
        assert_eq!(budget.usage.file_attempts, 0);
        assert_eq!(assets.finish().image_count(), 1);
    }

    #[test]
    fn a_failed_file_keeps_its_class_on_every_reference() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("w.webp"),
            b"RIFF\x1a\0\0\0WEBPVP8L\x0d\0\0\0/\0\0\0\x10\x07\x10\x11\x11\x88\x88\xfe\x07\0",
        )
        .unwrap();
        let mut assets = Assets::new(&Root::new(dir.path()).unwrap());
        let mut budget = Budget::default();
        ADMITS.with(|n| n.set(0));
        let mut admit = |assets: &mut Assets, path: &str| {
            let def = FileDef {
                path: path.to_owned(),
                hi: None,
            };
            assets.admit(&mut budget, def).unwrap()
        };
        for (path, refused) in [("w.webp", true), ("lost.png", false)] {
            let failed = Err(Failed::File { refused });
            assert_eq!(admit(&mut assets, path), failed, "{path}");
            assert_eq!(admit(&mut assets, path), failed, "{path}");
            assert!(assets.take_error(path).is_some(), "{path}");
            assert_eq!(admit(&mut assets, path), failed, "{path}");
            assert!(assets.take_error(path).is_none(), "{path}");
            assert_eq!(admit(&mut assets, path), failed, "{path}");
        }
        assert_eq!(ADMITS.with(std::cell::Cell::get), 2);
        assert_eq!((budget.usage.file_attempts, budget.usage.files), (2, 0));
    }

    #[test]
    fn paths_substitute_by_prefix() {
        let c = Choices {
            prefixes: vec![
                ("bg/*.png".into(), Some("dark.png".into())),
                ("fx/*".into(), None),
                ("parts/*.png|lift|".into(), Some("b.png".into())),
                ("parts/*.png|hidden|".into(), Some("c.png".into())),
            ],
        };
        assert_eq!(c.substitute("bg/*.png"), Path::File("bg/dark.png".into()));
        assert_eq!(c.substitute("fx/*"), Path::Missing);
        assert_eq!(
            c.substitute("parts/*.png|lift|"),
            Path::File("parts/b.png".into())
        );
        assert_eq!(
            c.substitute("parts/*.png|hidden|"),
            Path::File("parts/c.png".into())
        );
        assert_eq!(c.substitute("parts/*.png"), Path::Glob);
        assert_eq!(c.substitute("etc/*.png"), Path::Glob);
        assert_eq!(c.substitute("a.png"), Path::File("a.png".into()));
        assert!(is_movie("x/A.MP4") && !is_movie("a.png"));
    }
}
