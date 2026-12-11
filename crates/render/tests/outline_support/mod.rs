#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use render::{
    AttemptText, ClipTable, DefaultFont, OutlineError, OutlineText, Renderer, SkinBundle,
};
use skin_model::{FontReader, Layout, Side, Skin};
use tempfile::TempDir;

use super::font_support::{self, Spec};

pub const DEFAULT_FAMILY: &str = "Test Default";

pub fn default_spec() -> Spec {
    let mut s = font_support::cjk(DEFAULT_FAMILY);
    s.os2 = font_support::Os2::V4 { cap_height: 600 };
    s.glyphs[0].rect = Some([50, 0, 850, 600]);
    s
}

pub fn default_font() -> Arc<DefaultFont> {
    Arc::new(DefaultFont::from_data(font_support::build(&default_spec()), DEFAULT_FAMILY).unwrap())
}

#[derive(Clone, Debug)]
pub enum Value {
    Ref(i32),
    Literal(String),
}

#[derive(Clone, Debug)]
pub struct TextSpec {
    pub font: &'static str,
    pub size: i32,
    pub value: Value,
    pub rect: [i32; 4],
}

#[derive(Clone, Debug)]
pub struct FontRec {
    pub id: &'static str,
    pub path: &'static str,
    pub kind: Option<i32>,
}

pub fn folder(files: &[(&str, Vec<u8>)], fonts: &[FontRec], texts: &[TextSpec]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for (name, bytes) in files {
        fs::write(d.join(name), bytes).unwrap();
    }
    let fonts: Vec<String> = fonts
        .iter()
        .map(|f| match f.kind {
            Some(k) => format!(r#"{{"id": "{}", "path": "{}", "type": {k}}}"#, f.id, f.path),
            None => format!(r#"{{"id": "{}", "path": "{}"}}"#, f.id, f.path),
        })
        .collect();
    let records: Vec<String> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let value = match &t.value {
                Value::Ref(r) => format!(r#""ref": {r}"#),
                Value::Literal(s) => format!(r#""constantText": "{s}""#),
            };
            format!(
                r#"{{"id": "t{i}", "font": "{}", "size": {}, {value}}}"#,
                t.font, t.size
            )
        })
        .collect();
    let destinations: Vec<String> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let [x, y, w, h] = t.rect;
            let y = 1_080 - y - h;
            format!(r#"{{"id": "t{i}", "dst": [{{"x": {x}, "y": {y}, "w": {w}, "h": {h}}}]}}"#)
        })
        .collect();
    let json = format!(
        r#"{{"type": 0, "w": 1920, "h": 1080,
            "font": [{}],
            "text": [{}],
            "destination": [{}]}}"#,
        fonts.join(", "),
        records.join(", "),
        destinations.join(", ")
    );
    fs::write(d.join("s.json"), json).unwrap();
    dir
}

pub fn import(dir: &Path) -> skin_beatoraja::Imported {
    let (mut def, header) = skin_beatoraja::read_header(dir, "s.json").unwrap();
    let config = skin_beatoraja::Config::defaults(&header);
    skin_beatoraja::import(&mut def, &header, &config, skin_model::ScreenKind::Play).unwrap()
}

pub fn read_fonts(skin: &Skin) -> Vec<(u32, Vec<u8>)> {
    let mut reader = FontReader::new(skin.sheet());
    skin.outline_fonts()
        .into_iter()
        .map(|i| (i, reader.read(i).unwrap()))
        .collect()
}

pub fn producer(skin: &Skin, default: &Arc<DefaultFont>) -> Result<OutlineText, OutlineError> {
    OutlineText::new(skin, read_fonts(skin), default)
}

pub fn bundle_in(r: &Renderer, dir: &Path, default: &Arc<DefaultFont>) -> Arc<SkinBundle> {
    bundle_with(r, dir, |skin| Arc::new(producer(skin, default).unwrap()))
}

pub fn bundle_with(
    r: &Renderer,
    dir: &Path,
    text: impl FnOnce(&Skin) -> Arc<dyn AttemptText>,
) -> Arc<SkinBundle> {
    let imported = import(dir);
    let skin = imported.skin;
    let text = text(&skin);
    let variant = skin.variant([1_920, 1_080], &Layout::AUTHOR);
    let atlas = skin.atlas(variant, r.atlas_limits(), &|| false).unwrap();
    let scratch = imported.scratch.unwrap_or(Side::Left);
    let bundle = SkinBundle::new(Arc::new(skin), atlas, ClipTable::default(), scratch).unwrap();
    Arc::new(bundle.with_text(text).unwrap())
}

pub fn ttf() -> FontRec {
    FontRec {
        id: "f",
        path: "ttf.ttf",
        kind: None,
    }
}

pub fn distance_field() -> FontRec {
    FontRec {
        id: "d",
        path: "d.fnt",
        kind: Some(1),
    }
}

pub fn text(font: &'static str, size: i32, value: Value, rect: [i32; 4]) -> TextSpec {
    TextSpec {
        font,
        size,
        value,
        rect,
    }
}

pub fn decision_folder(
    files: &[(&str, Vec<u8>)],
    fonts: &[FontRec],
    texts: &[TextSpec],
) -> TempDir {
    let dir = folder(files, fonts, texts);
    let path = dir.path().join("s.json");
    let json = fs::read_to_string(&path).unwrap();
    fs::write(&path, json.replacen(r#""type": 0"#, r#""type": 6"#, 1)).unwrap();
    dir
}

pub fn decision_bundle_in(r: &Renderer, dir: &Path, default: &Arc<DefaultFont>) -> Arc<SkinBundle> {
    let (mut def, header) = skin_beatoraja::read_header(dir, "s.json").unwrap();
    let config = skin_beatoraja::Config::defaults(&header);
    let imported =
        skin_beatoraja::import(&mut def, &header, &config, skin_model::ScreenKind::Decision)
            .unwrap();
    let skin = imported.skin;
    let variant = skin.variant([1_920, 1_080], &Layout::AUTHOR);
    let atlas = skin.atlas(variant, r.atlas_limits(), &|| false).unwrap();
    let outline = skin.kept_layers().text;
    let text: Option<Arc<dyn AttemptText>> =
        outline.then(|| Arc::new(producer(&skin, default).unwrap()) as Arc<dyn AttemptText>);
    let bundle = SkinBundle::new(Arc::new(skin), atlas, ClipTable::default(), Side::Left).unwrap();
    Arc::new(match text {
        Some(t) => bundle.with_text(t).unwrap(),
        None => bundle,
    })
}

pub fn bitmap() -> FontRec {
    FontRec {
        id: "g",
        path: "g.fnt",
        kind: None,
    }
}

pub fn bitmap_files() -> Vec<(&'static str, Vec<u8>)> {
    let mut fnt = String::from(
        "info face=\"g\" size=8 padding=0,0,0,0\n\
         common lineHeight=8 base=8 scaleW=16 scaleH=8 pages=1\n\
         page id=0 file=\"g.png\"\n\
         chars count=2\n",
    );
    for (i, code) in [65, 66].into_iter().enumerate() {
        fnt += &format!(
            "char id={code} x={} y=0 width=8 height=8 xoffset=0 yoffset=0 xadvance=8 page=0\n",
            i * 8
        );
    }
    let mut png_bytes = Vec::new();
    {
        let mut e = png::Encoder::new(&mut png_bytes, 16, 8);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header()
            .unwrap()
            .write_image_data(&[255; 16 * 8 * 4])
            .unwrap();
    }
    vec![("g.fnt", fnt.into_bytes()), ("g.png", png_bytes)]
}
