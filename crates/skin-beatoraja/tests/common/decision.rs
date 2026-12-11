#![allow(dead_code)]

use std::path::Path;

use bms_model::TimeUs;
use skin_beatoraja::{
    Cancel, Config, ImportError, ImportFacts, Imported, LuaImported, LuaOutcome, import,
    read_header, read_lua_header,
};
use skin_model::{
    Atlas, DecisionFrame, DecisionScreen, DecisionTimers, FrameUv, Layout, Quad, QuadBatch,
    ResultLabels, ScreenKind, Skin, TextImage, TextTable, Variant,
};
use tempfile::TempDir;

use super::play::{LIMITS, quad_texel};
use super::selection::{IMAGES, SHEET, lua_images};
use super::{coord, font, png_with, write};

pub fn folder(body: &str) -> TempDir {
    let d = sheet();
    write(d.path(), "s.json", json(body).as_bytes());
    d
}

pub fn sheet() -> TempDir {
    let d = tempfile::tempdir().unwrap();
    png_with(d.path(), "s.png", SHEET, SHEET, coord);
    font(d.path(), "f.ttf");
    fnt(d.path(), "g.fnt");
    d
}

fn fnt(root: &Path, name: &str) {
    let mut s = String::from(
        "info face=\"t\" size=8 padding=0,0,0,0\n\
         common lineHeight=8 base=8 scaleW=128 scaleH=128 pages=1\n\
         page id=0 file=\"s.png\"\n\
         chars count=2\n",
    );
    for code in [65, 66] {
        s += &format!(
            "char id={code} x=0 y=0 width=8 height=8 xoffset=0 yoffset=0 xadvance=8 page=0\n"
        );
    }
    write(root, name, s.as_bytes());
}

pub fn json(body: &str) -> String {
    format!(
        r#"{{"type": 6, "w": 1920, "h": 1080,
            "source": [{{"id": "s", "path": "s.png"}}],
            "font": [{{"id": "f", "path": "f.ttf"}}, {{"id": "g", "path": "g.fnt"}}],
            "image": [{IMAGES}], {body}}}"#
    )
}

pub fn import_decision(root: &Path) -> Result<Imported, ImportError> {
    let (mut def, h) = read_header(root, "s.json")?;
    import(&mut def, &h, &Config::defaults(&h), ScreenKind::Decision)
}

pub fn lua_folder(pre: &str, body: &str) -> TempDir {
    lua_folder_with("", pre, body)
}

pub fn lua_folder_with(header: &str, pre: &str, body: &str) -> TempDir {
    let d = sheet();
    let entry = format!(
        "local skin = {{ type = 6, name = \"t\", w = 1920, h = 1080, {header} }}\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         skin.source = {{ {{ id = \"s\", path = \"s.png\" }} }}\n\
         skin.font = {{ {{ id = \"f\", path = \"f.ttf\" }}, {{ id = \"g\", path = \"g.fnt\" }} }}\n\
         skin.image = {{ {images} }}\n\
         {pre}\n\
         {body}\n\
         return skin\n",
        images = lua_images()
    );
    write(d.path(), "s.luaskin", entry.as_bytes());
    d
}

pub fn lua_outcome(root: &Path, facts: &ImportFacts) -> Result<LuaOutcome, ImportError> {
    let cancel = Cancel::new();
    let h = read_lua_header(root, "s.luaskin", &cancel)?;
    h.import(&Config::defaults(h.header()), facts, &cancel)
}

#[track_caller]
pub fn lua_decision(root: &Path) -> Result<LuaImported, ImportError> {
    match lua_outcome(root, &ImportFacts::unavailable(ScreenKind::Decision))? {
        LuaOutcome::Imported(i) => Ok(i),
        LuaOutcome::Pending(p) => panic!("{p:?}"),
    }
}

pub fn labels() -> ResultLabels {
    ResultLabels {
        title: "AB".to_owned(),
        subtitle: "B".to_owned(),
        artist: "A".to_owned(),
        subartist: "BB".to_owned(),
        genre: "AA".to_owned(),
        target: String::new(),
    }
}

pub struct Dec {
    pub skin: Skin,
    pub atlas: Atlas,
    pub dec: DecisionScreen,
    pub batch: QuadBatch,
    pub timers: DecisionTimers,
}

impl Dec {
    pub fn new(skin: Skin) -> Self {
        let atlas = skin.atlas(Variant::Lo, LIMITS, &|| false).unwrap();
        let mut dec = skin.prepare_decision();
        skin.update_decision(&mut dec, &labels()).unwrap();
        let batch = QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity());
        Self {
            skin,
            atlas,
            dec,
            batch,
            timers: DecisionTimers {
                screen: Some(TimeUs(0)),
                fadeout: None,
                input: None,
            },
        }
    }

    pub fn requests(&self) -> Vec<(u16, String)> {
        self.skin
            .decision_text_requests(&self.dec, [1_920, 1_080], &Layout::AUTHOR)
            .into_iter()
            .map(|r| (r.slot, r.text))
            .collect()
    }

    pub fn attach_lines(&mut self) {
        let mut lines = vec![None; self.skin.text_slots()];
        for (slot, _) in self.requests() {
            let uv = FrameUv {
                uv: [0.0, 0.0, 0.5, 0.5],
                layer: 1,
            };
            lines[slot as usize] = TextImage::new(uv, [0.0, 0.0, 1.0, 1.0], 1.0);
        }
        self.skin
            .attach_decision_text(&mut self.dec, TextTable::new(lines))
            .unwrap();
    }

    pub fn frame(&mut self, ms: i64) -> Vec<Quad> {
        self.frame_at(TimeUs(ms * 1_000))
    }

    pub fn frame_at(&mut self, now: TimeUs) -> Vec<Quad> {
        self.batch.clear();
        let frame = DecisionFrame {
            now,
            target: [1_920, 1_080],
            layout: &Layout::AUTHOR,
            timers: self.timers,
        };
        self.skin
            .build_decision(&mut self.dec, &frame, self.atlas.uvs(), &mut self.batch)
            .unwrap();
        self.batch.quads().to_vec()
    }

    pub fn drawn(&mut self, ms: i64) -> Vec<([u8; 2], f32)> {
        let quads = self.frame(ms);
        quads
            .iter()
            .map(|q| {
                let [x, y, ..] = quad_texel(&self.atlas, q);
                ([x, y], q.rect[1])
            })
            .collect()
    }

    pub fn tops(&mut self, ms: i64) -> Vec<f32> {
        self.tops_at(TimeUs(ms * 1_000))
    }

    pub fn tops_at(&mut self, now: TimeUs) -> Vec<f32> {
        let mut t: Vec<f32> = self.frame_at(now).iter().map(|q| q.rect[1]).collect();
        t.sort_by(f32::total_cmp);
        t
    }
}
