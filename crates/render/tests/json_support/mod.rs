#![allow(dead_code)]

use std::fs;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;

use render::{ClipTable, Renderer, SkinBundle};
use skin_model::{Layout, Side};
use tempfile::TempDir;

pub const GLYPHS: [(char, [u8; 3]); 5] = [
    ('A', [255, 0, 0]),
    ('B', [0, 255, 0]),
    ('C', [0, 0, 255]),
    ('D', [255, 255, 0]),
    ('E', [0, 255, 255]),
];

#[track_caller]
pub fn colour(c: char) -> [u8; 3] {
    GLYPHS.iter().find(|(g, _)| *g == c).unwrap().1
}

pub const TITLE: [i32; 4] = [600, 100, 100, 100];
pub const ARTIST: [i32; 4] = [800, 100, 100, 100];
pub const GENRE: [i32; 4] = [1_000, 100, 100, 100];
pub const FULL_TITLE: [i32; 4] = [1_200, 100, 100, 100];
pub const BACKGROUND: [i32; 4] = [0, 900, 100, 100];
pub const ANIMATION: [i32; 4] = [200, 900, 100, 100];
pub const LIFT_PAINT: [i32; 4] = [20, 880, 430, 200];
pub const TRIM_LINE: i32 = 880;
pub const FOLLOWER: [i32; 4] = [600, 800, 100, 50];
pub const ADDITIVE: [i32; 4] = [1_500, 900, 100, 100];
pub const LANE_LENGTH: i32 = 600;

pub const MAGENTA: [u8; 3] = [255, 0, 255];
pub const RED: [u8; 3] = [255, 0, 0];

pub fn png(path: &Path, w: u32, h: u32, texel: impl Fn(u32, u32) -> [u8; 4]) {
    let file = fs::File::create(path).unwrap();
    let mut e = png::Encoder::new(BufWriter::new(file), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let data: Vec<u8> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .flat_map(|(x, y)| texel(x, y))
        .collect();
    e.write_header().unwrap().write_image_data(&data).unwrap();
}

fn font(dir: &Path) {
    let mut s = String::from(
        "info face=\"solid\" size=100 padding=0,0,0,0\n\
         common lineHeight=100 base=100 scaleW=512 scaleH=128 pages=1\n\
         page id=0 file=\"f.png\"\n",
    );
    for (i, (c, _)) in GLYPHS.iter().enumerate() {
        s.push_str(&format!(
            "char id={} x={} y=0 width=100 height=100 xoffset=0 yoffset=0 xadvance=100 \
             page=0 chnl=15\n",
            u32::from(*c),
            i * 100
        ));
    }
    fs::write(dir.join("f.fnt"), s).unwrap();
    png(&dir.join("f.png"), 512, 128, |x, y| {
        let cell = usize::try_from(x / 100).unwrap();
        match GLYPHS.get(cell) {
            Some((_, [r, g, b])) if y < 100 => [*r, *g, *b, 255],
            _ => [0; 4],
        }
    });
}

fn dst(id: &str, extra: &str, [x, y, w, h]: [i32; 4]) -> String {
    let y = 1_080 - y - h;
    format!(r#"{{"id": "{id}"{extra}, "dst": [{{"x": {x}, "y": {y}, "w": {w}, "h": {h}}}]}}"#)
}

fn lanes() -> String {
    let mut v: Vec<String> = (0..7)
        .map(|i| format!(r#"{{"x": {}, "y": 200, "w": 50, "h": 600}}"#, 100 + 50 * i))
        .collect();
    v.push(r#"{"x": 20, "y": 200, "w": 80, "h": 600}"#.to_owned());
    v.join(", ")
}

fn json() -> String {
    let eight = |id: &str| format!("[{}]", vec![format!("\"{id}\""); 8].join(", "));
    let texts = [("title", 10), ("artist", 14), ("genre", 13), ("full", 12)]
        .map(|(id, r)| format!(r#"{{"id": "{id}", "font": "f", "size": 100, "ref": {r}}}"#))
        .join(", ");
    let [ax, ay, aw, ah] = ANIMATION;
    let ay = 1_080 - ay - ah;
    let animation = format!(
        r#"{{"id": "w", "loop": 1000, "dst": [{{"time": 0, "x": {ax}, "y": {ay}, "w": {aw}, "h": {ah}}},
            {{"time": 1000, "x": {}, "y": {ay}, "w": {aw}, "h": {ah}}}]}}"#,
        ax + 1_000
    );
    let destinations = [
        r#"{"id": "notes", "dst": [{"x": 0, "y": 0, "w": 0, "h": 0}]}"#.to_owned(),
        dst("w", "", BACKGROUND),
        dst("w", r#", "blend": 2"#, ADDITIVE),
        animation,
        dst("liftc", "", LIFT_PAINT),
        dst("w", r#", "offset": 3"#, FOLLOWER),
        dst("title", "", TITLE),
        dst("artist", "", ARTIST),
        dst("genre", "", GENRE),
        dst("full", "", FULL_TITLE),
    ]
    .join(", ");
    format!(
        r#"{{"type": 0, "w": 1920, "h": 1080,
            "source": [{{"id": "w", "path": "w.png"}}, {{"id": "m", "path": "m.png"}}],
            "font": [{{"id": "f", "path": "f.fnt"}}],
            "image": [{{"id": "w", "src": "w", "x": 0, "y": 0, "w": 16, "h": 16}},
                      {{"id": "n", "src": "w", "x": 0, "y": 0, "w": 8, "h": 8}}],
            "liftCover": [{{"id": "liftc", "src": "m", "x": 0, "y": 0, "w": 16, "h": 16,
                            "disapearLine": 200}}],
            "note": {{"id": "notes", "note": {n}, "lnstart": {n}, "lnend": {n},
                      "lnbody": {n}, "lnactive": {active}, "hcnstart": {n}, "hcnend": {n},
                      "hcnbody": {n}, "hcnactive": {n}, "hcndamage": {n},
                      "hcnreactive": {n}, "mine": {n}, "dst": [{lanes}]}},
            "text": [{texts}],
            "destination": [{destinations}]}}"#,
        n = eight("n"),
        active = eight("w"),
        lanes = lanes(),
    )
}

pub fn folder() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("s.json"), json()).unwrap();
    font(d);
    png(&d.join("w.png"), 16, 16, |_, _| [255, 0, 0, 255]);
    png(&d.join("m.png"), 16, 16, |_, _| [255, 0, 255, 255]);
    dir
}

pub fn import(dir: &Path) -> skin_beatoraja::Imported {
    let (mut def, header) = skin_beatoraja::read_header(dir, "s.json").unwrap();
    let config = skin_beatoraja::Config::defaults(&header);
    let imported =
        skin_beatoraja::import(&mut def, &header, &config, skin_model::ScreenKind::Play).unwrap();
    let notes = &imported.report.notes;
    assert!(
        notes
            .iter()
            .all(|n| n.severity != skin_beatoraja::Severity::Dropped),
        "{notes:?}"
    );
    assert_eq!(imported.report.usage.texts, 4, "{notes:?}");
    imported
}

pub fn bundle_in(r: &Renderer, dir: &Path) -> Arc<SkinBundle> {
    let imported = import(dir);
    let skin = imported.skin;
    let variant = skin.variant([1_920, 1_080], &Layout::AUTHOR);
    let atlas = skin.atlas(variant, r.atlas_limits(), &|| false).unwrap();
    let scratch = imported.scratch.unwrap_or(Side::Left);
    Arc::new(SkinBundle::new(Arc::new(skin), atlas, ClipTable::default(), scratch).unwrap())
}

pub fn bundle(r: &Renderer) -> (TempDir, Arc<SkinBundle>) {
    let dir = folder();
    let b = bundle_in(r, dir.path());
    (dir, b)
}

pub fn centre(pixels: &[u8], [x, y, w, h]: [i32; 4]) -> [u8; 3] {
    let at = |v: i32| u32::try_from(v).unwrap();
    rgb(pixels, (at(x + w / 2), at(y + h / 2)))
}

pub fn text_at(pixels: &[u8]) -> [[u8; 3]; 4] {
    [TITLE, ARTIST, GENRE, FULL_TITLE].map(|rect| centre(pixels, rect))
}

pub fn rgb(pixels: &[u8], (x, y): (u32, u32)) -> [u8; 3] {
    let i = usize::try_from((y * 1_920 + x) * 4).unwrap();
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}
