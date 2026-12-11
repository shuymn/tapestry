//! The behaviour matrix (design.md "Shortening Launch-Based Checks", the
//! controller steps and the values dump): each test is one cell of a state
//! and the controller input given in it, played on the game's real threads
//! with a controller fed through the input thread's device path, and checks
//! the values its captures' JSON record (and `player.toml` where the cell
//! names it).

use super::*;

/// The controller every cell configures: lanes 1 to 7 on buttons 1 to 7,
/// the scratch's two directions on buttons 8 and 9, START on 10 and SELECT
/// on 11.
fn write_pad_device(fx: &Fixture) {
    let lane = |control: u32, lane: u8| game::LaneKey { control, lane };
    let mut lanes: Vec<game::LaneKey> = (1..=7_u8).map(|n| lane(u32::from(n), n)).collect();
    lanes.extend([lane(8, 0), lane(9, 0)]);
    let device = DeviceSettings {
        controller: game::KeyConfig {
            lanes,
            start: Some(10),
            select: Some(11),
            scratch_positive: Some(8),
            scratch_negative: Some(9),
            ..game::KeyConfig::default()
        },
        controller_device: Some(game::ControllerDevice {
            vendor_id: 0x1234,
            product_id: 0x5678,
            interface: None,
        }),
        ..DeviceSettings::default()
    };
    game::save_settings(&fx.data().join("device.toml"), &device).unwrap();
}

/// Writes `player.toml` as `version = 2` and `text`.
fn write_player(fx: &Fixture, text: &str) {
    fs::create_dir_all(fx.data()).unwrap();
    fs::write(
        fx.data().join("player.toml"),
        format!("version = 2\n{text}"),
    )
    .unwrap();
}

/// A play skin with no destinations and a 2 500 ms loading time, as the
/// `[skins.play]` lines of `player.toml`.
fn play_skin(fx: &Fixture) -> String {
    let skin = fx.base.join("play-skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080, "loadend": 2500, "destination": []}"#,
    )
    .unwrap();
    format!(
        "[skins.play]\nroot = '{}'\nentry = 's.json'\n",
        skin.display()
    )
}

/// The HUD skin's three numbers, each drawn from a digit sheet of one
/// solid colour under option 270 (START or SELECT held): the lane cover
/// (number 14) in red, the duration (312) in green and its green number
/// (313) in blue, with where each one's last digit cell's centre lands in
/// the 1280×720 capture.
const HUD_NUMBERS: [(u32, [u8; 3], [usize; 2]); 3] = [
    (14, [255, 0, 0], [340, 490]),
    (312, [0, 255, 0], [740, 490]),
    (313, [0, 0, 255], [1_140, 490]),
];

/// A play skin with a 2 500 ms loading time drawing [`HUD_NUMBERS`] in
/// four cells of 60×90 at x = 300, 900 and 1 500 and y = 300 from the
/// bottom of its 1920×1080 canvas (690 from the top), as the
/// `[skins.play]` lines of `player.toml`.
fn hud_skin(fx: &Fixture) -> String {
    let skin = fx.base.join("hud-skin");
    fs::create_dir_all(&skin).unwrap();
    let mut sources = Vec::new();
    let mut values = Vec::new();
    let mut dsts = Vec::new();
    for (i, (number, colour, _)) in HUD_NUMBERS.iter().enumerate() {
        let name = format!("n{i}.png");
        let file = fs::File::create(skin.join(&name)).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(file), 100, 20);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let [r, g, b] = *colour;
        let texels: Vec<u8> = (0..100 * 20).flat_map(|_| [r, g, b, 255]).collect();
        e.write_header().unwrap().write_image_data(&texels).unwrap();
        sources.push(format!(r#"{{"id": "s{i}", "path": "{name}"}}"#));
        values.push(format!(
            r#"{{"id": "v{i}", "src": "s{i}", "w": 100, "h": 20, "divx": 10, "digit": 4, "ref": {number}}}"#
        ));
        dsts.push(format!(
            r#"{{"id": "v{i}", "op": [270], "dst": [{{"x": {}, "y": 300, "w": 60, "h": 90}}]}}"#,
            300 + 600 * i
        ));
    }
    fs::write(
        skin.join("s.json"),
        format!(
            r#"{{"type": 0, "w": 1920, "h": 1080, "loadend": 2500,
                "source": [{}], "value": [{}], "destination": [{}]}}"#,
            sources.join(", "),
            values.join(", "),
            dsts.join(", ")
        ),
    )
    .unwrap();
    format!(
        "[skins.play]\nroot = '{}'\nentry = 's.json'\n",
        skin.display()
    )
}

/// Which of [`HUD_NUMBERS`] the capture `png` shows, in their order.
fn drawn_hud(png: &Path) -> [bool; 3] {
    HUD_NUMBERS.map(|(_, colour, [x, y])| {
        let at = pixel(png, x, y);
        colour.iter().zip(at).all(|(&w, g)| w.abs_diff(g) <= 40)
    })
}

/// A decision skin whose input time is 500 ms and whose scene lasts 20 s,
/// as the `[skins.decision]` lines of `player.toml`.
fn decision_skin(fx: &Fixture) -> String {
    let skin = fx.base.join("decision-skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.luaskin"),
        "local skin = { type = 6, name = \"d\", w = 1920, h = 1080 }\n\
         if not skin_config then return skin end\n\
         skin.scene = 20000 skin.input = 500 skin.fadeout = 500\n\
         return skin\n",
    )
    .unwrap();
    format!(
        "[skins.decision]\nroot = '{}'\nentry = 's.luaskin'\n",
        skin.display()
    )
}

/// The colours of the selection skin's image 40 frames, frame 0 first.
const GAUGE_COLOURS: [[u8; 3]; 6] = [
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [255, 255, 0],
    [255, 0, 255],
    [0, 255, 255],
];

/// A selection skin with the song list's essentials (its slots and text,
/// in a self-made bitmap font) and one image of six frames, chosen by
/// image index 40 (`settings.gauge`), each frame a colour of
/// [`GAUGE_COLOURS`], drawn as a 200-pixel square centred at (500, 540)
/// of its 1920×1080 canvas, as the `[skins.selection]` lines of
/// `player.toml`.
fn gauge_selection_skin(fx: &Fixture) -> String {
    let skin = fx.base.join("selection-skin");
    fs::create_dir_all(&skin).unwrap();
    write_png(&skin.join("s.png"), 64, 16);
    write_png(&skin.join("f.png"), 16, 16);
    let file = fs::File::create(skin.join("g.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 48, 8);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let texels: Vec<u8> = (0..8)
        .flat_map(|_| {
            (0..48).flat_map(|x| {
                let [r, g, b] = GAUGE_COLOURS[x / 8];
                [r, g, b, 255]
            })
        })
        .collect();
    e.write_header().unwrap().write_image_data(&texels).unwrap();
    let glyph = |id: u32| {
        format!(
            "char id={id} x=0 y=0 width=16 height=16 xoffset=0 yoffset=0 xadvance=16 page=0 chnl=15\n"
        )
    };
    fs::write(
        skin.join("f.fnt"),
        format!(
            "info face=\"t\" size=16 padding=0,0,0,0\n\
             common lineHeight=16 base=16 scaleW=16 scaleH=16 pages=1\n\
             page id=0 file=\"f.png\"\nchars count=2\n{}{}",
            glyph(97),
            glyph(98)
        ),
    )
    .unwrap();
    fs::write(
        skin.join("s.luaskin"),
        "local skin = { type = 5, name = \"t\", w = 1920, h = 1080 }
if not skin_config then return skin end
skin.source = { { id = \"s\", path = \"s.png\" }, { id = \"gs\", path = \"g.png\" } }
skin.font = { { id = \"f\", path = \"f.fnt\" } }
skin.image = {
  { id = \"b\", src = \"s\", x = 0, y = 0, w = 8, h = 8 },
  { id = \"gauge\", src = \"gs\", x = 0, y = 0, w = 48, h = 8, divx = 6, len = 6, ref = 40 },
}
skin.imageset = { { id = \"set\", images = { \"b\", \"b\", \"b\", \"b\", \"b\", \"b\" } } }
skin.text = { { id = \"t\", font = \"f\", size = 30, ref = 10 } }
local function slots()
  local s = {}
  for i = 0, 6 do
    s[#s + 1] = { id = \"set\", dst = { { x = 1000, y = 900 - i * 100, w = 800, h = 80 } } }
  end
  return s
end
skin.songlist = { id = \"list\", center = 3, liston = slots(), listoff = slots(),
  text = { { id = \"t\", dst = { { x = 10, y = 10, w = 700, h = 40 } } } } }
skin.destination = {
  { id = \"list\", dst = { { x = 0, y = 0, w = 0, h = 0 } } },
  { id = \"gauge\", dst = { { x = 400, y = 440, w = 200, h = 200 } } },
}
return skin
",
    )
    .unwrap();
    format!(
        "[skins.selection]\nroot = '{}'\nentry = 's.luaskin'\n",
        skin.display()
    )
}

/// The frame of the gauge skin's image 40 the capture `png` shows, by the
/// colour at the square's centre: (333, 360) of the 1280×720 capture.
fn drawn_gauge(png: &Path) -> Option<i64> {
    let at = pixel(png, 333, 360);
    GAUGE_COLOURS
        .iter()
        .position(|c| c.iter().zip(at).all(|(&w, g)| w.abs_diff(g) <= 40))
        .map(|i| i64::try_from(i).unwrap())
}

/// The raw JSON value at `path` (keys joined by `.`) of the object `json`:
/// an object's or a string's text with its delimiters, a number, `true`,
/// `false` or `null`.
fn json_at<'a>(json: &'a str, path: &str) -> &'a str {
    let mut at = json.trim();
    for key in path.split('.') {
        at = member(at, key).unwrap_or_else(|| panic!("no {path} in {json}"));
    }
    at
}

/// `key`'s value in the object `obj`.
fn member<'a>(obj: &'a str, key: &str) -> Option<&'a str> {
    let bytes = obj.as_bytes();
    let want = format!("\"{key}\"");
    let (mut depth, mut i, mut string) = (0_i32, 0, false);
    while i < bytes.len() {
        let b = bytes[i];
        if string {
            match b {
                b'\\' => i += 1,
                b'"' => string = false,
                _ => {}
            }
        } else {
            match b {
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth -= 1,
                b'"' => {
                    if depth == 1 && obj[i..].starts_with(&want) {
                        let rest = obj[i + want.len()..].trim_start();
                        let rest = rest.strip_prefix(':')?.trim_start();
                        return Some(&rest[..value_len(rest)]);
                    }
                    string = true;
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// The length of the JSON value `s` starts with.
fn value_len(s: &str) -> usize {
    let bytes = s.as_bytes();
    let (mut depth, mut string) = (0_i32, false);
    for (i, &b) in bytes.iter().enumerate() {
        if string {
            if b == b'"' && bytes[i - 1] != b'\\' {
                string = false;
                if depth == 0 {
                    return i + 1;
                }
            }
            continue;
        }
        match b {
            b'"' => string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                if depth == 0 {
                    return i;
                }
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            b',' if depth == 0 => return i,
            _ => {}
        }
    }
    s.len()
}

/// The `values` of the capture `name`'s JSON.
fn values(fx: &Fixture, name: &str) -> String {
    let side = fs::read_to_string(fx.base.join("out").join(name))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    json_at(&side, "values").to_owned()
}

/// `path` of `values`, a string's quotes removed.
fn val(values: &str, path: &str) -> String {
    json_at(values, path).trim_matches('"').to_owned()
}

/// `path` of `values` as a number.
fn num(values: &str, path: &str) -> i64 {
    val(values, path)
        .parse()
        .unwrap_or_else(|_| panic!("{path} in {values}"))
}

/// The run of `steps` under `fx`, which must exit 0.
fn run_ok(fx: &Fixture, steps: &[&str]) -> String {
    let (out, stdout, stderr) = fx.run_drained(&mut fx.command(&scenario(steps)), RUN_LIMIT);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    stdout
}

/// The `JSON` parser here reads nested values, strings and scalars.
#[test]
fn matrix_json_reads_nested_values() {
    let j = r#"{"a":1,"values":{"gauge":{"kind":"Hard","value":null},"s":"x,}"},"b":[1,{"c":2}]}"#;
    assert_eq!(json_at(j, "a"), "1");
    assert_eq!(json_at(j, "values.gauge.kind"), "\"Hard\"");
    assert_eq!(json_at(j, "values.gauge.value"), "null");
    assert_eq!(json_at(j, "values.s"), "\"x,}\"");
    assert_eq!(json_at(j, "b"), "[1,{\"c\":2}]");
}

/// M-LOAD-FIRST: the first loading frame after the decision screen records
/// the values the loading state evaluates: the state, the chosen gauge at
/// its rule's start, lane option and failure handling, the covers from the
/// presentation snapshot, and the speed readouts that snapshot gives at
/// the chosen chart's library tempo, each concrete on that first frame
/// (design.md "Rendering and Skins", the loading frame's settings and
/// speed readouts): at 120 BPM, Floating from START with G 300 and
/// SUDDEN+ 300 solve to `H` 2.8, the hi-speed 280, 500 ms and green 300,
/// the uncovered variants 714 ms, and MAIN's variants the same from the
/// library's exact MAIN.
#[test]
fn matrix_load_first() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_load_first");
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    write_player(
        &fx,
        &format!(
            "lane_option = \"mirror\"\ndisplayed_gauge = 3\non_failure = \"play-to-end\"\n\
             [covers]\nsudden = 300\nsudden_on = true\n{}",
            play_skin(&fx)
        ),
    );
    run_ok(
        &fx,
        &[
            "capture = { loading = true, file = \"l.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ],
    );
    let v = values(&fx, "l.json");
    assert_eq!(val(&v, "state"), "loading", "{v}");
    assert_eq!(val(&v, "lane_option"), "1", "{v}");
    assert_eq!(val(&v, "on_failure"), "play-to-end", "{v}");
    assert_eq!(val(&v, "gauge.valid"), "true", "{v}");
    assert_eq!(val(&v, "cover.permille"), "300", "{v}");
    assert_eq!(val(&v, "cover.enabled"), "true", "{v}");
    assert_eq!(val(&v, "cover.adjusting"), "false", "{v}");
    // The default preset's gauge 3, HARD, at its rule's start.
    let hard = &rules::beatoraja_style().gauges[3];
    assert_eq!(val(&v, "gauge.kind"), "Hard", "{v}");
    assert_eq!(num(&v, "gauge.value"), hard.start.0, "{v}");
    assert_eq!(num(&v, "bpm.current_x100"), 12_000, "{v}");
    assert_eq!(num(&v, "bpm.min_x100"), 12_000, "{v}");
    assert_eq!(num(&v, "bpm.max_x100"), 12_000, "{v}");
    assert_eq!(num(&v, "hispeed.x100"), 280, "{v}");
    assert_eq!(num(&v, "duration.ms"), 500, "{v}");
    assert_eq!(num(&v, "duration.green"), 300, "{v}");
    assert_eq!(
        val(&v, "duration.variants"),
        "[500,714,500,714,500,714,500,714]",
        "{v}"
    );
    eprintln!("M-LOAD-FIRST values: {v}");
}

/// The default preset's gauges in its order (design.md "Standard
/// Presets": easiest first), each with the number `settings.gauge` gives
/// it, its index in that order.
const GAUGE_ORDER: [&str; 6] = ["AssistEasy", "Easy", "Normal", "Hard", "ExHard", "Hazard"];

/// M-PANEL-GAUGE: the displayed gauge starts at NORMAL, index 2, and
/// panel 1's white key 3 steps it to the next of the preset's gauges,
/// easiest first and wrapping from HAZARD to ASSIST EASY, which the select
/// screen gives its skin at each step as the image index 40 frame of the
/// same number; panel 3's white key 5
/// switches `on_failure`. The next play uses both: with HARD shown, a log
/// that presses nothing empties it, and the play enters Closing, then its
/// result, under `"close"`, and plays to its end under `"play-to-end"`;
/// `player.toml` keeps both (design.md "Input", option panels; "Gauges
/// and Session Policy"; "Play Lifecycle", Closing).
#[test]
fn matrix_panel_gauge() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_panel_gauge");
    // 32 notes from 2 s: enough misses to empty HARD.
    // `#00138` marks it 7-key, as `chart_text`'s does.
    let mut text = "#PLAYER 1\n#TITLE dense\n#BPM 120\n#WAV01 key.wav\n#00138:01\n".to_owned();
    for measure in 1..=2 {
        text.push_str(&format!("#00{measure}11:{}\n", "01".repeat(16)));
    }
    write_text_chart(&fx, "dense", &text);
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    write_pad_device(&fx);
    write_player(&fx, &gauge_selection_skin(&fx));
    let gauge_step = "pad = { presses = [[\"start\", 0, 500], [\"key3\", 200, 250]] }";
    let shots: Vec<String> = (0..=7)
        .map(|k| format!("capture = {{ select_at = 0, file = \"s{k}.png\" }}"))
        .collect();
    // Steps 1 to 6 go round the order once, from NORMAL; 7 comes to HARD.
    let mut steps = vec![shots[0].as_str()];
    for shot in &shots[1..] {
        steps.push(gauge_step);
        steps.push(shot.as_str());
    }
    let play = [
        "select = { path = \"library/dense/dense.bms\" }",
        "play = { input = \"logs/none.tprl\", until = \"end\" }",
        "result = \"back\"",
    ];
    steps.push("capture = { at = 1000, file = \"close.png\" }");
    steps.extend(play);
    // Panel 3: START and SELECT held, white key 5.
    steps.extend([
        "pad = { presses = [[\"start\", 0, 600], [\"select\", 50, 600], [\"key5\", 300, 350]] }",
        "capture = { select_at = 0, file = \"s8.png\" }",
        "capture = { at = 1000, file = \"end.png\" }",
    ]);
    steps.extend(play);
    steps.push("quit = {}");
    let stdout = run_ok(&fx, &steps);
    assert!(
        lines(&stdout, "skin: selection:")
            .first()
            .is_some_and(|l| l.starts_with("skin: selection: installed")),
        "{stdout}"
    );
    // The gauge the select screen gives, and the frame of image 40 its
    // skin drew for it, by the frame's colour.
    let shown = |k: usize| {
        let v = values(&fx, &format!("s{k}.json"));
        assert_eq!(val(&v, "state"), "selection", "s{k}: {v}");
        let drawn = drawn_gauge(&fx.base.join("out").join(format!("s{k}.png")));
        (
            val(&v, "settings.gauge.kind"),
            drawn,
            num(&v, "settings.gauge_shift"),
        )
    };
    for k in 0..=7 {
        let index = (2 + k) % GAUGE_ORDER.len();
        let drawn = Some(i64::try_from(index).unwrap());
        assert_eq!(
            shown(k),
            (GAUGE_ORDER[index].to_owned(), drawn, 0),
            "step {k}"
        );
    }
    assert_eq!(shown(8), ("Hard".to_owned(), Some(3), 1));
    let close = values(&fx, "close.json");
    let end = values(&fx, "end.json");
    for (v, policy) in [(&close, "close"), (&end, "play-to-end")] {
        assert_eq!(val(v, "gauge.kind"), "Hard", "{v}");
        assert_eq!(val(v, "on_failure"), policy, "{v}");
    }
    let plays: Vec<&str> = lines(&stdout, "play 1: ");
    assert_eq!(plays.len(), 2, "{stdout}");
    assert!(
        plays[0].starts_with("play 1: Aborted(GaugeFailed)"),
        "{stdout}"
    );
    assert!(plays[1].starts_with("play 1: Completed"), "{stdout}");
    let closings = lines(&stdout, "closing: ");
    assert_eq!(closings.len(), 1, "{stdout}");
    assert!(closings[0].ends_with("ran out"), "{stdout}");
    assert_eq!(lines(&stdout, "result: viewing ").len(), 2, "{stdout}");
    let player: toml::Table = fs::read_to_string(fx.data().join("player.toml"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        player.get("version").and_then(toml::Value::as_integer),
        Some(2),
        "{player}"
    );
    assert_eq!(
        player
            .get("displayed_gauge")
            .and_then(toml::Value::as_integer),
        Some(3),
        "{player}"
    );
    assert_eq!(
        player.get("on_failure").and_then(toml::Value::as_str),
        Some("play-to-end"),
        "{player}"
    );
}

/// M-START-HUD: START held through part of the loading state and part of
/// the play shows as `cover.adjusting` (skin condition 270) on the frames
/// drawn while it is held, and not after its release, and the readouts
/// that condition shows are concrete under the hold in both: the cover's
/// permille and, at 120 BPM with the default Floating G 300 from START,
/// the hi-speed 400, 500 ms and green 300. A skin drawing numbers 14, 312
/// and 313 under option 270 draws all three while START is held, in the
/// loading state and in the play, and none after the release (design.md
/// "Play Adjustments", publication; "Rendering and Skins", the loading
/// frame's settings and speed readouts).
#[test]
fn matrix_start_hud() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_start_hud");
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    write_player(&fx, &hud_skin(&fx));
    let stdout = run_ok(
        &fx,
        &[
            "pad = { on = \"loading\", presses = [[\"start\", 0, 1500]] }",
            // Released before the first note at 2.0 s: autoplay's key
            // presses under START would step the hi-speed.
            "pad = { on = \"chart\", presses = [[\"start\", 500, 1700]] }",
            "capture = { loading_at = 700, file = \"load-held.png\" }",
            // Within the skin's 2 500 ms loading time.
            "capture = { loading_at = 2000, file = \"load-free.png\" }",
            "capture = { at = 1200, file = \"play-held.png\" }",
            "capture = { at = 3200, file = \"play-free.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ],
    );
    let load = values(&fx, "load-held.json");
    let held = values(&fx, "play-held.json");
    let free = values(&fx, "play-free.json");
    eprintln!("M-START-HUD\n{load}\n{held}\n{free}\n{stdout}");
    // What is drawn first: the three numbers under the hold, none after.
    let out = fx.base.join("out");
    assert_eq!(val(&values(&fx, "load-free.json"), "state"), "loading");
    for (png, want) in [
        ("load-held.png", [true; 3]),
        ("load-free.png", [false; 3]),
        ("play-held.png", [true; 3]),
        ("play-free.png", [false; 3]),
    ] {
        assert_eq!(drawn_hud(&out.join(png)), want, "{png}");
    }
    assert_eq!(val(&load, "state"), "loading", "{load}");
    assert_eq!(val(&load, "cover.adjusting"), "true", "{load}");
    assert_eq!(val(&held, "state"), "play", "{held}");
    assert_eq!(val(&held, "cover.adjusting"), "true", "{held}");
    for v in [&load, &held] {
        assert_eq!(num(v, "cover.permille"), 0, "{v}");
        assert_eq!(num(v, "hispeed.x100"), 400, "{v}");
        assert_eq!(num(v, "duration.ms"), 500, "{v}");
        assert_eq!(num(v, "duration.green"), 300, "{v}");
    }
    assert_eq!(val(&free, "state"), "play", "{free}");
    assert_eq!(val(&free, "cover.adjusting"), "false", "{free}");
}

/// The steps of a play of chart `a` by autoplay, captured at chart time
/// 1 000 ms as `name`, then back to selection.
fn captured_play(name: &str) -> [String; 4] {
    [
        format!("capture = {{ at = 1000, file = \"{name}.png\" }}"),
        "select = { path = \"library/a/a.bms\" }".to_owned(),
        "play = { input = \"auto\", until = \"end\" }".to_owned(),
        "result = \"back\"".to_owned(),
    ]
}

/// Panel 1's white key 5: `[hispeed] mode` between Floating and Classic.
const MODE_SWITCH: &str = "pad = { presses = [[\"start\", 0, 500], [\"key5\", 200, 250]] }";

/// The hi-speed of the play captured as `name`.
fn play_hispeed(fx: &Fixture, name: &str) -> i64 {
    let v = values(fx, &format!("{name}.json"));
    assert_eq!(val(&v, "state"), "play", "{name}: {v}");
    num(&v, "hispeed.x100")
}

/// M-PANEL-CLASSIC: panel 1's white key 5 switching Floating to Classic
/// before any play makes the first play's hi-speed Classic's saved
/// multiplier, 2.50 here (design.md "Play Adjustments", transitions:
/// Classic's preparation takes the saved multiplier; "Input", option
/// panels).
#[test]
fn matrix_panel_classic() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_panel_classic");
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    write_player(&fx, "[hispeed]\nclassic_hispeed_x100 = 250\n");
    let mut steps = vec![MODE_SWITCH.to_owned()];
    steps.extend(captured_play("classic"));
    steps.push("quit = {}".to_owned());
    run_ok(&fx, &steps.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(play_hispeed(&fx, "classic"), 250);
}

/// M-PANEL-CLASSIC-AFTER: the same switch right after a Floating play,
/// whose solve at 120 BPM with G 300 is 4.00, makes the next play's
/// hi-speed Classic's saved 2.50, not that solve (design.md "Play
/// Adjustments", transitions).
#[test]
fn matrix_panel_classic_after_floating() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_panel_classic_after_floating");
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    write_player(&fx, "[hispeed]\nclassic_hispeed_x100 = 250\n");
    let mut steps: Vec<String> = captured_play("floating").into();
    steps.push(MODE_SWITCH.to_owned());
    steps.extend(captured_play("classic"));
    steps.push("quit = {}".to_owned());
    run_ok(&fx, &steps.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(play_hispeed(&fx, "floating"), 400);
    assert_eq!(play_hispeed(&fx, "classic"), 250);
}

/// M-PANEL-KEYS: on the select screen START and SELECT with a key are the
/// option panels' only (design.md "Controller Play Loop", selection;
/// "Play Adjustments", settings): panel 1's white key 1 and scratch and
/// panel 2's black key 2, then the switch to Classic and panel 1's white
/// key 1 again, change neither the target green number, nor SUDDEN+'s
/// amount, nor Classic's saved multiplier, as the adjustments those keys
/// make in a play would. In Floating at 120 BPM, G 300 with SUDDEN+ 300
/// solves to 2.80 and the cover reads 300; in Classic the play takes the
/// saved 2.50; `player.toml` keeps all three.
#[test]
fn matrix_panel_keys_adjust_nothing() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_panel_keys_adjust_nothing");
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    write_player(
        &fx,
        "[hispeed]\nclassic_hispeed_x100 = 250\n[covers]\nsudden = 300\nsudden_on = true\n",
    );
    let mut steps = vec![
        "pad = { presses = [[\"start\", 0, 800], [\"key1\", 200, 250], [\"scratch-\", 400, 450]] }"
            .to_owned(),
        "pad = { presses = [[\"select\", 0, 500], [\"key2\", 200, 250]] }".to_owned(),
    ];
    steps.extend(captured_play("floating"));
    steps.push(
        "pad = { presses = [[\"start\", 0, 800], [\"key5\", 200, 250], [\"key1\", 400, 450]] }"
            .to_owned(),
    );
    steps.extend(captured_play("classic"));
    steps.push("quit = {}".to_owned());
    run_ok(&fx, &steps.iter().map(String::as_str).collect::<Vec<_>>());
    let floating = values(&fx, "floating.json");
    assert_eq!(num(&floating, "hispeed.x100"), 280, "{floating}");
    assert_eq!(num(&floating, "cover.permille"), 300, "{floating}");
    assert_eq!(play_hispeed(&fx, "classic"), 250);
    let player: toml::Table = fs::read_to_string(fx.data().join("player.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let int = |table: &str, key: &str| {
        player
            .get(table)
            .and_then(|t| t.get(key))
            .and_then(toml::Value::as_integer)
    };
    assert_eq!(
        int("hispeed", "classic_hispeed_x100"),
        Some(250),
        "{player}"
    );
    assert_eq!(int("hispeed", "green_target"), Some(300), "{player}");
    assert_eq!(int("covers", "sudden"), Some(300), "{player}");
}

/// M-PANEL-COVER: on the select screen, panel 3 (START and SELECT held)
/// edits the targeted cover: the white key 7 moves the target from
/// SUDDEN+ to LIFT, the black key 6 turns LIFT's switch on, and two
/// scratch down steps raise its amount by 10 ‰ each; SUDDEN+ stays as it
/// was, and `player.toml` keeps the change at the run's end (design.md
/// "Input", option panels; "Settings Files").
#[test]
fn matrix_panel_cover() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_panel_cover");
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    write_player(
        &fx,
        "[covers]
sudden = 300
",
    );
    run_ok(
        &fx,
        &[
            "pad = { presses = [[\"start\", 0, 1300], [\"select\", 50, 1300],              [\"key7\", 300, 350], [\"key6\", 500, 550], [\"scratch-\", 700, 750],              [\"scratch-\", 900, 950]] }",
            "quit = {}",
        ],
    );
    let player: toml::Table = fs::read_to_string(fx.data().join("player.toml"))
        .unwrap()
        .parse()
        .unwrap();
    let covers = player.get("covers").and_then(toml::Value::as_table);
    let get = |key: &str| covers.and_then(|c| c.get(key)).cloned();
    assert_eq!(get("lift_on"), Some(toml::Value::Boolean(true)), "{player}");
    assert_eq!(get("lift"), Some(toml::Value::Integer(20)), "{player}");
    assert_eq!(get("sudden"), Some(toml::Value::Integer(300)), "{player}");
    assert_eq!(
        get("sudden_on"),
        Some(toml::Value::Boolean(false)),
        "{player}"
    );
}

/// M-READY-START: START pressed and released in READY, before chart time
/// 0, cancels and restarts nothing: the play keeps its READY generation (one
/// per play), READY's timers keep their start (a capture on READY's axis
/// before the press and one after it name the same origin and chart start),
/// and the input log plays to its end with its judgments unchanged
/// (design.md "Play Lifecycle", the start gate).
#[test]
fn matrix_ready_start() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_ready_start");
    let chart = write_chart(&fx.library(), "a", "譜面A");
    write_log(
        &fx.base.join("logs").join("all.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    write_pad_device(&fx);
    write_player(&fx, &play_skin(&fx));
    let stdout = run_ok(
        &fx,
        &[
            "capture = { at = 500, file = \"plain.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"logs/all.tprl\", until = \"end\" }",
            "result = \"back\"",
            "pad = { on = \"chart\", presses = [[\"start\", -700, -600]] }",
            "capture = { ready_at = 100, file = \"before.png\" }",
            "capture = { at = 500, file = \"pressed.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"logs/all.tprl\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ],
    );
    let plain = values(&fx, "plain.json");
    let pressed = values(&fx, "pressed.json");
    let side = |name: &str| fs::read_to_string(fx.base.join("out").join(name)).unwrap();
    let (before, after) = (side("before.json"), side("pressed.json"));
    eprintln!("M-READY-START\n{plain}\n{pressed}\n{before}\n{after}\n{stdout}");
    assert_eq!(val(&plain, "state"), "play", "{plain}");
    assert_eq!(val(&pressed, "state"), "play", "{pressed}");
    // The generation counts the session's READY states: one per play.
    assert_eq!(
        num(&pressed, "ready_generation"),
        num(&plain, "ready_generation") + 1,
        "{plain}\n{pressed}"
    );
    // READY's origin (timer 40's start) and the chart's start, read before
    // the press and after it, are the same.
    for key in ["ready_origin_us", "play_at_us"] {
        assert_eq!(json_at(&before, key), json_at(&after, key), "{key}");
    }
    let plays = lines(&stdout, "play 1: ");
    assert_eq!(plays.len(), 2, "{stdout}");
    assert!(
        plays
            .iter()
            .all(|l| l.starts_with("play 1: Completed; perfect 4 ")),
        "{stdout}"
    );
}

/// M-SUD-DBL: with SUDDEN+ on, START held with the scratch moves the cover
/// and a START pressed again soon after the release, not within 500 ms of
/// the first press, toggles nothing; START held with the scratch and
/// pressed again within 500 ms of its first press toggles nothing either,
/// the adjusting hold being no START-only activation; a bare START followed
/// within 500 ms by a START held with the scratch toggles nothing, shown
/// while that hold lasts and after its release, the adjustment cancelling
/// the toggle the release would make; a bare START double press toggles
/// SUDDEN+ (design.md "Play Adjustments", dispatch and gestures). A log with no press plays each: the session's recording
/// window holds the chart's generated input, which leaves the scratch's
/// presses room.
#[test]
fn matrix_sud_dbl() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_sud_dbl");
    write_chart(&fx.library(), "a", "譜面A");
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    write_pad_device(&fx);
    write_player(
        &fx,
        &format!(
            "[covers]\nsudden = 200\nsudden_on = true\n{}",
            play_skin(&fx)
        ),
    );
    let play = [
        "select = { path = \"library/a/a.bms\" }",
        "play = { input = \"logs/none.tprl\", until = \"end\" }",
        "result = \"back\"",
    ];
    let mut steps = vec![
        "pad = { on = \"chart\", presses = [[\"start\", 300, 1300], [\"scratch+\", 500, 800], \
         [\"start\", 1400, 1450]] }",
        "capture = { at = 1000, file = \"a-held.png\" }",
        "capture = { at = 2000, file = \"a.png\" }",
    ];
    steps.extend(play);
    steps.extend([
        "pad = { on = \"chart\", presses = [[\"start\", 300, 600], [\"scratch+\", 350, 500], \
         [\"start\", 700, 750]] }",
        "capture = { at = 2000, file = \"c.png\" }",
    ]);
    steps.extend(play);
    steps.extend([
        "pad = { on = \"chart\", presses = [[\"start\", 300, 350], [\"start\", 500, 1300], \
         [\"scratch+\", 600, 900]] }",
        "capture = { at = 1000, file = \"d-held.png\" }",
        "capture = { at = 2000, file = \"d.png\" }",
    ]);
    steps.extend(play);
    steps.extend([
        "pad = { on = \"chart\", presses = [[\"start\", 300, 350], [\"start\", 500, 550]] }",
        "capture = { at = 2000, file = \"b.png\" }",
    ]);
    steps.extend(play);
    steps.push("quit = {}");
    let stdout = run_ok(&fx, &steps);
    let (a_held, a, c, d_held, d, b) = (
        values(&fx, "a-held.json"),
        values(&fx, "a.json"),
        values(&fx, "c.json"),
        values(&fx, "d-held.json"),
        values(&fx, "d.json"),
        values(&fx, "b.json"),
    );
    eprintln!("M-SUD-DBL\n{a_held}\n{a}\n{c}\n{d_held}\n{d}\n{b}\n{stdout}");
    let plays = lines(&stdout, "play 1: ");
    assert_eq!(plays.len(), 4, "{stdout}");
    assert!(
        plays.iter().all(|l| l.starts_with("play 1: Completed")),
        "{stdout}"
    );
    assert_eq!(val(&a_held, "cover.adjusting"), "true", "{a_held}");
    assert!(num(&a_held, "cover.permille") > 200, "{a_held}");
    assert_eq!(val(&a, "cover.enabled"), "true", "{a}");
    assert_eq!(
        num(&a, "cover.permille"),
        num(&a_held, "cover.permille"),
        "{a}"
    );
    assert_eq!(val(&c, "cover.enabled"), "true", "{c}");
    assert_eq!(val(&d_held, "cover.enabled"), "true", "{d_held}");
    assert_eq!(val(&d_held, "cover.adjusting"), "true", "{d_held}");
    assert!(
        num(&d_held, "cover.permille") > num(&c, "cover.permille"),
        "{d_held}"
    );
    assert_eq!(val(&d, "cover.enabled"), "true", "{d}");
    assert_eq!(val(&b, "cover.enabled"), "false", "{b}");
}

/// M-CTRL-LOOP: the play loop from the controller alone: a black key
/// cancels the decision screen and a white key skips it; START and SELECT
/// held for the quit hold time quit the loading state, back to selection,
/// an autoplay play onto its result, and a log play into Closing, where
/// START alone retries, each a quit hold time after the later press,
/// not at it; START alone in
/// the audio tail skips to the result, where the key 5 retries and the
/// key 1 goes back (design.md "Controller Play Loop").
#[test]
fn matrix_ctrl_loop() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_ctrl_loop");
    let chart = write_chart(&fx.library(), "a", "譜面A");
    write_tail_chart(&fx.library());
    write_log(
        &fx.base.join("logs").join("all.tprl"),
        &hits(&chart, |_| true),
        1,
    );
    write_pad_device(&fx);
    let skin = fx.base.join("play-skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080, "loadend": 2500, "close": 3000, "destination": []}"#,
    )
    .unwrap();
    write_player(
        &fx,
        &format!(
            "{}[skins.play]\nroot = '{}'\nentry = 's.json'\n",
            decision_skin(&fx),
            skin.display()
        ),
    );
    let skip = "pad = { on = \"choice\", presses = [[\"key1\", 900, 950]] }";
    let stdout = run_ok(
        &fx,
        &[
            // 1-2: the decision screen cancelled.
            "pad = { on = \"choice\", presses = [[\"key2\", 900, 950]] }",
            "select = { path = \"library/a/a.bms\", decision = \"skin\", returns = true }",
            // 3-5: skipped, and the loading state quit; held on into
            // selection, both open panel 3, which the next choice waits
            // out.
            skip,
            "pad = { on = \"loading\", presses = [[\"start\", 100, 1500], [\"select\", 100, 1500]] }",
            "select = { path = \"library/a/a.bms\", decision = \"skin\", returns = true }",
            // 6-11: a log play quit into Closing, retried there, played to
            // its end and left by the key 1.
            skip,
            "pad = { on = \"chart\", presses = [[\"start\", 500, 1700], [\"select\", 500, 1700], \
             [\"start\", 2200, 2250]] }",
            "select = { path = \"library/a/a.bms\", decision = \"skin\" }",
            "play = { input = \"logs/all.tprl\", until = { by = \"pad\", lands = \"retry\" } }",
            "play = { input = \"logs/all.tprl\", until = \"end\" }",
            "result = \"pad-back\"",
            // 12-16: an autoplay play quit by the same hold, onto its
            // result, and back; held from 1 200 ms, it quits at 2 200 ms,
            // past the first note (2 000 ms) and before the second.
            skip,
            "pad = { on = \"chart\", presses = [[\"start\", 1200, 2700], [\"select\", 1200, 2700]] }",
            "select = { path = \"library/a/a.bms\", decision = \"skin\" }",
            "play = { input = \"auto\", until = { by = \"pad\", lands = \"result\" } }",
            "result = \"pad-back\"",
            // 17-23: the tail skipped, retried by the key 5, and back.
            skip,
            "pad = { on = \"chart\", presses = [[\"start\", 4500, 4550]] }",
            "select = { path = \"library/tail/tail.bms\", decision = \"skin\" }",
            "play = { input = \"auto\", until = { by = \"pad\", lands = \"result\" } }",
            "result = \"pad-retry\"",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"pad-back\"",
            "quit = {}",
        ],
    );
    eprintln!("M-CTRL-LOOP\n{stdout}");
    // Each decision screen drew its skin and was left well before its
    // 20 s scene ended.
    let decisions = lines(&stdout, "dev: decision ");
    assert_eq!(decisions.len(), 5, "{stdout}");
    assert!(decisions.iter().all(|d| d.contains(": skin,")), "{stdout}");
    let spans = lines(&stdout, "dev: span decision ");
    assert_eq!(spans.len(), 5, "{stdout}");
    for s in &spans {
        let (first, last) = (figure(s, "first"), figure(s, "last"));
        assert!(last - first < 5_000_000, "{s}");
    }
    // The loading state quit made no attempt; the log's quit closed and
    // was retried to the end, the autoplay quit landed on its result after
    // the quit hold time (its first note judged, so not at the press), and
    // the tail's skip and the result's retry each completed.
    let plays: Vec<&str> = stdout
        .lines()
        .filter(|l| l.starts_with("play ") && l.as_bytes().get(5).is_some_and(u8::is_ascii_digit))
        .collect();
    let want = [
        "play 1: Aborted(Quit)",
        "play 2: Completed; perfect 4 ",
        "play 1: Aborted(Quit); perfect 1 great 0 good 0 bad 0 poor 0;",
        "play 1: Completed",
        "play 2: Completed",
    ];
    assert_eq!(plays.len(), want.len(), "{stdout}");
    for (l, w) in plays.iter().zip(want) {
        assert!(l.starts_with(w), "{l}: {w}\n{stdout}");
    }
    let closings = lines(&stdout, "closing: ");
    assert_eq!(closings.len(), 1, "{stdout}");
    assert!(closings[0].ends_with(", retried"), "{stdout}");
    // design.md "Controller Play Loop" (hold to quit): Closing begins at
    // the later press plus the quit hold time (1 000 ms by default), play
    // time 1 500 ms here, not at the press, and before the release at
    // 1 700 ms.
    let from = closings[0]
        .strip_prefix("closing: from ")
        .and_then(|r| r.split(' ').next())
        .and_then(|n| n.parse::<i64>().ok())
        .unwrap_or_else(|| panic!("{}", closings[0]));
    assert!((1_500_000..1_700_000).contains(&from), "{}", closings[0]);
}

/// A play the controller should land on its result that ends without its
/// presses acting (the START meant to skip the tail comes after the play,
/// tail and all, is over) fails its `play` step, as a timed command that
/// misses does (design.md "Shortening Launch-Based Checks", `play`).
#[test]
fn a_pad_landing_the_play_never_reaches_fails_its_step() {
    let fx = Fixture::new();
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    let (out, stdout, stderr) = fx.run_drained(
        &mut fx.command(&scenario(&[
            "pad = { on = \"chart\", presses = [[\"start\", 9000, 9050]] }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"auto\", until = { by = \"pad\", lands = \"result\" } }",
            "result = \"back\"",
            "quit = {}",
        ])),
        RUN_LIMIT,
    );
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("step 3 (play): the play ended without the controller's quit or skip"),
        "{stderr}"
    );
}

/// Presses waiting for the chart of a choice whose decision screen is
/// cancelled are dropped back on selection: a `now` step after it waits
/// for its own presses only, and the next choice's play takes none of
/// them, START held from 300 to 1 700 ms of the cancelled chart showing
/// as no adjustment at 1 000 ms of the played one (design.md "Shortening
/// Launch-Based Checks", controller steps).
#[test]
fn presses_whose_chart_never_came_are_dropped() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "presses_whose_chart_never_came_are_dropped");
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    write_player(&fx, &decision_skin(&fx));
    let run = fx.run_bounded(
        &scenario(&[
            "pad = { on = \"choice\", presses = [[\"key2\", 900, 950]] }",
            "pad = { on = \"chart\", presses = [[\"start\", 300, 1700]] }",
            "select = { path = \"library/a/a.bms\", decision = \"skin\", returns = true }",
            "pad = { presses = [[\"start\", 0, 50]] }",
            "pad = { on = \"choice\", presses = [[\"key1\", 900, 950]] }",
            "capture = { at = 1000, file = \"p.png\" }",
            "select = { path = \"library/a/a.bms\", decision = \"skin\" }",
            "play = { input = \"auto\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ]),
        std::time::Duration::from_secs(240),
    );
    let Some((out, stdout, stderr)) = run else {
        panic!("the run did not end within 240 s: a step waited on presses not its own");
    };
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let v = values(&fx, "p.json");
    assert_eq!(val(&v, "state"), "play", "{v}");
    assert_eq!(val(&v, "cover.adjusting"), "false", "{v}");
}

#[test]
fn a_pad_choice_waits_for_the_decision_skin_it_cancels() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "a_pad_choice_waits_for_the_decision_skin_it_cancels");
    write_chart(&fx.library(), "a", "譜面A");
    write_pad_device(&fx);
    write_player(&fx, &decision_skin(&fx));
    let stdout = run_ok(
        &fx,
        &[
            "cursor = { path = \"library/a/a.bms\" }",
            "pad = { on = \"choice\", presses = [[\"key2\", 900, 950]] }",
            "pad = { presses = [[\"key1\", 0, 50]] }",
            "quit = {}",
        ],
    );
    let decisions = lines(&stdout, "dev: decision ");
    assert_eq!(decisions.len(), 1, "{stdout}");
    assert!(decisions[0].contains(": skin,"), "{stdout}");
    let spans = lines(&stdout, "dev: span decision ");
    assert_eq!(spans.len(), 1, "{stdout}");
    assert!(
        figure(spans[0], "last") - figure(spans[0], "first") < 5_000_000,
        "{stdout}"
    );
    assert!(lines(&stdout, "play 1:").is_empty(), "{stdout}");
}

#[test]
fn a_pad_choice_after_entering_a_folder_waits_for_the_decision_skin() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(
        &fx,
        "a_pad_choice_after_entering_a_folder_waits_for_the_decision_skin",
    );
    write_chart(&fx.library(), "a", "a");
    write_chart(&fx.library(), "b", "aa");
    write_chart(&fx.library().join("bbbbb"), "x", "aaa");
    write_chart(&fx.library().join("bbbbb"), "y", "aaaa");
    write_pad_device(&fx);
    write_player(&fx, &decision_skin(&fx));
    let stdout = run_ok(
        &fx,
        &[
            "cursor = { path = \"library/b/b.bms\" }",
            "cursor = { path = \"library/bbbbb/x/x.bms\" }",
            "cursor = { path = \"library/bbbbb/y/y.bms\" }",
            "cursor = { path = \"library/a/a.bms\" }",
            "pad = { presses = [[\"key2\", 0, 50], [\"scratch-\", 300, 350]] }",
            "pad = { on = \"choice\", presses = [[\"key2\", 900, 950]] }",
            "pad = { presses = [[\"key1\", 0, 50]] }",
            "pad = { presses = [[\"key1\", 0, 50]] }",
            "quit = {}",
        ],
    );
    assert_eq!(lines(&stdout, "select: chose x.bms ").len(), 1, "{stdout}");
    let decisions = lines(&stdout, "dev: decision ");
    assert_eq!(decisions.len(), 1, "{stdout}");
    assert!(decisions[0].contains(": skin,"), "{stdout}");
    let spans = lines(&stdout, "dev: span decision ");
    assert_eq!(spans.len(), 1, "{stdout}");
    assert!(
        figure(spans[0], "last") - figure(spans[0], "first") < 5_000_000,
        "{stdout}"
    );
    assert!(lines(&stdout, "play 1:").is_empty(), "{stdout}");
}

#[test]
fn a_pad_step_after_its_choice_presses_went_waits_for_no_label() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(
        &fx,
        "a_pad_step_after_its_choice_presses_went_waits_for_no_label",
    );
    write_chart(&fx.library(), "a", "a");
    write_chart(&fx.library(), "b", "b");
    write_pad_device(&fx);
    write_player(&fx, &decision_skin(&fx));
    let mut command = fx.command(&scenario(&[
        "cursor = { path = \"library/a/a.bms\" }",
        "pad = { on = \"choice\", presses = [[\"key2\", 900, 950]] }",
        "pad = { on = \"loading\", presses = [[\"start\", 100, 1500], [\"select\", 100, 1500]] }",
        "pad = { presses = [[\"key1\", 0, 50]] }",
        "cursor = { path = \"library/b/b.bms\" }",
        "pad = { presses = [[\"scratch+\", 0, 50]] }",
        "quit = {}",
    ]));
    command.env("TAPESTRY_DEV_DECISION_FAULTS", "allocrefuse1");
    let (out, stdout, stderr) = fx.run_drained(&mut command, RUN_LIMIT);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let decisions = lines(&stdout, "dev: decision ");
    assert_eq!(decisions.len(), 1, "{stdout}");
    assert!(decisions[0].contains(": fallback:refused,"), "{stdout}");
    assert!(lines(&stdout, "play 1:").is_empty(), "{stdout}");
}

/// Presses waiting for the chart of a practice choice are kept through
/// the practice page, which is no entry into selection, and reach the
/// round its Start plays: START held from 500 to 1 500 ms of the round's
/// chart shows as an adjustment at 1 000 ms (design.md "Shortening
/// Launch-Based Checks", controller steps; "Controller Play Loop", the
/// practice page).
#[test]
fn presses_for_a_practice_choice_reach_its_round() {
    let fx = practice_fixture();
    let _keep = KeepOnFailure::of(&fx, "presses_for_a_practice_choice_reach_its_round");
    write_pad_device(&fx);
    run_ok(
        &fx,
        &[
            "pad = { on = \"chart\", presses = [[\"start\", 500, 1500]] }",
            "capture = { at = 1000, file = \"p.png\" }",
            "practice = { path = \"library/a/a.bms\", from = 1, to = 2, speed = 100, \
             lead_in_ms = 2500, gauge = 20, repeat = true, input = \"logs/k7.tprl\", rounds = 1 }",
            "quit = {}",
        ],
    );
    let v = values(&fx, "p.json");
    assert_eq!(val(&v, "state"), "play", "{v}");
    assert_eq!(val(&v, "cover.adjusting"), "true", "{v}");
}

/// A play skin with no destinations, a 2 500 ms loading time and a 3 000
/// ms Closing, as the `[skins.play]` lines of `player.toml`.
fn closing_skin(fx: &Fixture) -> String {
    let skin = fx.base.join("closing-skin");
    fs::create_dir_all(&skin).unwrap();
    fs::write(
        skin.join("s.json"),
        r#"{"type": 0, "w": 1920, "h": 1080, "loadend": 2500, "close": 3000, "destination": []}"#,
    )
    .unwrap();
    format!(
        "[skins.play]\nroot = '{}'\nentry = 's.json'\n",
        skin.display()
    )
}

/// The saved records of played attempts, oldest first, decoded.
fn played(fx: &Fixture) -> Vec<replay::PlayRecord> {
    let (paths, _) = fx.played_records();
    paths
        .iter()
        .map(|p| replay::decode(&fs::read(p).unwrap(), &DecodeLimits::default()).unwrap())
        .collect()
}

/// The `play <n>: ` report lines of `stdout`.
fn play_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|l| l.starts_with("play ") && l.as_bytes().get(5).is_some_and(u8::is_ascii_digit))
        .collect()
}

/// M-PRACTICE-LOOP: the practice page's round trip (design.md "Play
/// Lifecycle", Practice; "Mid-Chart Start and Section Repeat"; "Practice
/// Speed Changes"): the page opened by its key is set to measure 2 at
/// 75 %, a 2 s lead-in and the displayed gauge at 20 %, and its Start plays
/// two rounds of the section, repeat on, each saved as a section-repeat
/// record at that speed; Back returns to selection, and the next full play
/// of the chart keeps none of the page's settings: it runs at 1× with the
/// gauge at its start and is saved as a full play. The round shows the
/// chart's 120 BPM at 75 %, 90, and the gauge the page set, in its
/// lead-in.
#[test]
fn matrix_practice_loop() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_practice_loop");
    let chart = write_chart(&fx.library(), "a", "譜面A");
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    write_pad_device(&fx);
    write_player(&fx, &play_skin(&fx));
    let stdout = run_ok(
        &fx,
        &[
            // In the round's lead-in: the section starts at 2 s of the 1×
            // chart, 2 667 ms at 75 %, its 2 s lead-in at 667 ms.
            "capture = { at = 2000, file = \"round.png\" }",
            "practice = { path = \"library/a/a.bms\", from = 2, to = 2, speed = 75, \
             lead_in_ms = 2000, gauge = 20, repeat = true, input = \"logs/none.tprl\", rounds = 2 }",
            "capture = { select_at = 0, file = \"back.png\" }",
            "capture = { at = 1000, file = \"full.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ],
    );
    eprintln!("M-PRACTICE-LOOP\n{stdout}");
    // Chosen to practise; the page shows at its opening and again after
    // the rounds, where Back leaves it.
    assert!(
        lines(&stdout, "select: chose a.bms to practice ").len() == 1,
        "{stdout}"
    );
    assert_eq!(
        lines(&stdout, "practice: on the practice screen").len(),
        2,
        "{stdout}"
    );
    let round = values(&fx, "round.json");
    // A round stays in READY through its committed lead-in (design.md
    // "State Model", READY).
    assert_eq!(val(&round, "state"), "ready", "{round}");
    assert_eq!(num(&round, "bpm.current_x100"), 9_000, "{round}");
    assert_eq!(val(&round, "gauge.kind"), "Normal", "{round}");
    assert_eq!(
        num(&round, "gauge.value"),
        20 * rules::GaugeValue::PERCENT,
        "{round}"
    );
    assert_eq!(val(&values(&fx, "back.json"), "state"), "selection");
    // The default preset's gauge 2, NORMAL, at its rule's start.
    let normal = &rules::beatoraja_style().gauges[2];
    let full = values(&fx, "full.json");
    assert_eq!(val(&full, "state"), "play", "{full}");
    assert_eq!(num(&full, "bpm.current_x100"), 12_000, "{full}");
    assert_eq!(val(&full, "gauge.kind"), "Normal", "{full}");
    assert_eq!(num(&full, "gauge.value"), normal.start.0, "{full}");
    // Two rounds, then the full play, each completed and saved.
    let plays = play_lines(&stdout);
    assert_eq!(plays.len(), 3, "{stdout}");
    assert!(plays.iter().all(|l| l.contains(": Completed")), "{stdout}");
    let records = played(&fx);
    assert_eq!(records.len(), 3, "{stdout}");
    let slow = bms_model::Speed::from_twentieths(15).unwrap();
    for r in &records[..2] {
        assert!(
            matches!(r.play_type, PlayType::SectionRepeat(_)),
            "{:?}",
            r.play_type
        );
        assert_eq!(r.speed, slow);
    }
    assert_eq!(records[2].play_type, PlayType::Full);
    assert_eq!(records[2].speed, bms_model::Speed::NORMAL);
    for r in &records {
        assert_eq!(r.chart.identity.resolved_hash, chart.identity.resolved_hash);
    }
}

/// M-RETRY-KEEPS: each retry plays the same chart under the same settings
/// (design.md "Controller Play Loop", Closing and the result; "Play
/// Lifecycle", Closing; "Seeds per Attempt"): chart B (150 BPM) chosen
/// beside chart A (120 BPM) with MIRROR, HARD shown, SUDDEN+ 300 and play
/// to the end on failure; quit by START and SELECT held into Closing, where
/// START alone retries with no result; that retry played to its end, and
/// its result's key 5 retries again. The first and the last play show
/// chart B's tempo and the same gauge, lane option, failure handling,
/// cover and hi-speed; each of the three attempts saves chart B's record
/// under MIRROR at 1×, each with a seed of its own.
#[test]
fn matrix_retry_keeps_chart_and_settings() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_retry_keeps_chart_and_settings");
    write_chart(&fx.library(), "a", "譜面A");
    let b = write_text_chart(
        &fx,
        "b",
        "#PLAYER 1\n#TITLE fast\n#BPM 150\n#WAV01 key.wav\n#00138:01\n#00111:01010101\n",
    );
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    write_pad_device(&fx);
    write_player(
        &fx,
        &format!(
            "lane_option = \"mirror\"\ndisplayed_gauge = 3\non_failure = \"play-to-end\"\n\
             [covers]\nsudden = 300\nsudden_on = true\n{}",
            closing_skin(&fx)
        ),
    );
    let stdout = run_ok(
        &fx,
        &[
            // Held from 500 ms, the quit enters Closing at 1 500 ms; START
            // alone released in it at 2 250 ms retries.
            "pad = { on = \"chart\", presses = [[\"start\", 500, 1700], [\"select\", 500, 1700], \
             [\"start\", 2200, 2250]] }",
            "capture = { at = 1000, file = \"first.png\" }",
            "select = { path = \"library/b/b.bms\" }",
            "play = { input = \"logs/none.tprl\", until = { by = \"pad\", lands = \"retry\" } }",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "capture = { at = 1000, file = \"again.png\" }",
            "result = \"pad-retry\"",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"pad-back\"",
            "quit = {}",
        ],
    );
    eprintln!("M-RETRY-KEEPS\n{stdout}");
    let closings = lines(&stdout, "closing: ");
    assert_eq!(closings.len(), 1, "{stdout}");
    assert!(closings[0].ends_with(", retried"), "{stdout}");
    // Closing's retry shows no result; the next two plays' results show.
    assert_eq!(lines(&stdout, "result: viewing ").len(), 2, "{stdout}");
    let first = values(&fx, "first.json");
    let again = values(&fx, "again.json");
    for v in [&first, &again] {
        assert_eq!(val(v, "state"), "play", "{v}");
        assert_eq!(num(v, "bpm.current_x100"), 15_000, "{v}");
        assert_eq!(val(v, "gauge.kind"), "Hard", "{v}");
        assert_eq!(val(v, "lane_option"), "1", "{v}");
        assert_eq!(val(v, "on_failure"), "play-to-end", "{v}");
        assert_eq!(val(v, "cover.enabled"), "true", "{v}");
        assert_eq!(num(v, "cover.permille"), 300, "{v}");
    }
    for key in ["hispeed.x100", "gauge.value"] {
        assert_eq!(
            num(&first, key),
            num(&again, key),
            "{key}\n{first}\n{again}"
        );
    }
    let records = played(&fx);
    assert_eq!(records.len(), 3, "{stdout}");
    for r in &records {
        assert_eq!(r.chart.identity.resolved_hash, b.identity.resolved_hash);
        assert_eq!(r.chart.transform.id, "mirror");
        assert_eq!(r.play_type, PlayType::Full);
        assert_eq!(r.speed, bms_model::Speed::NORMAL);
    }
    let seeds: std::collections::BTreeSet<u64> =
        records.iter().map(|r| r.chart.random_seed).collect();
    assert_eq!(seeds.len(), 3, "a retry draws a seed of its own");
}

#[test]
fn matrix_closing_takes_no_adjustment() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_closing_takes_no_adjustment");
    write_chart(&fx.library(), "a", "譜面A");
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    write_pad_device(&fx);
    write_player(
        &fx,
        &format!(
            "[covers]\nsudden = 300\nsudden_on = true\n{}",
            closing_skin(&fx)
        ),
    );
    let stdout = run_ok(
        &fx,
        &[
            "pad = { on = \"chart\", presses = [[\"start\", 500, 1700], [\"select\", 500, 1700], \
             [\"start\", 2000, 4000], [\"key1\", 2100, 2150], [\"scratch+\", 2200, 2400]] }",
            "capture = { at = 1000, file = \"before.png\" }",
            "capture = { closing_at = 1000, file = \"closing.png\" }",
            "select = { path = \"library/a/a.bms\" }",
            "play = { input = \"logs/none.tprl\", until = { by = \"pad\", lands = \"retry\" } }",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"back\"",
            "quit = {}",
        ],
    );
    eprintln!("M-CLOSING-INPUT\n{stdout}");
    let closings = lines(&stdout, "closing: ");
    assert_eq!(closings.len(), 1, "{stdout}");
    assert!(closings[0].ends_with(", retried"), "{stdout}");
    let before = values(&fx, "before.json");
    let closing = values(&fx, "closing.json");
    assert_eq!(val(&closing, "state"), "closing", "{closing}");
    assert_eq!(val(&closing, "cover.adjusting"), "false", "{closing}");
    for v in [&before, &closing] {
        assert_eq!(val(v, "cover.enabled"), "true", "{v}");
        assert_eq!(num(v, "cover.permille"), 300, "{v}");
    }
    assert_eq!(
        num(&closing, "hispeed.x100"),
        num(&before, "hispeed.x100"),
        "{before}\n{closing}"
    );
    let toml = fs::read_to_string(fx.data().join("player.toml")).unwrap();
    assert!(toml.contains("sudden = 300"), "{toml}");
}

#[test]
fn matrix_retry_redraws_a_random_chart() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_retry_redraws_a_random_chart");
    write_text_chart(&fx, "r", RANDOM_SOUNDS);
    write_wav_at(&fx.library().join("r").join("other.wav"), 4_000);
    write_log(&fx.base.join("logs").join("none.tprl"), &[], 1);
    write_pad_device(&fx);
    write_player(&fx, &closing_skin(&fx));
    let stdout = run_ok(
        &fx,
        &[
            "pad = { on = \"chart\", presses = [[\"start\", 500, 1700], [\"select\", 500, 1700], \
             [\"start\", 2200, 2250]] }",
            "select = { path = \"library/r/r.bms\" }",
            "play = { input = \"logs/none.tprl\", until = { by = \"pad\", lands = \"retry\" } }",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"pad-retry\"",
            "play = { input = \"logs/none.tprl\", until = \"end\" }",
            "result = \"pad-back\"",
            "quit = {}",
        ],
    );
    eprintln!("M-RETRY-RANDOM\n{stdout}");
    assert_eq!(
        lines(&stdout, "retry: the draw's"),
        [
            "retry: the draw's bank shares 1 files and decoded 0",
            "retry: the draw's sounds load",
            "retry: the draw's bank shares 1 files and decoded 1",
        ],
        "{stdout}"
    );
    let records = played(&fx);
    assert_eq!(records.len(), 3, "{stdout}");
    for (n, r) in records.iter().enumerate() {
        let seed = n as u64 + 1;
        assert_eq!(r.chart.random_seed, seed);
        assert_eq!(
            r.chart.identity.random_results,
            random_results(RANDOM_SOUNDS, seed)
        );
    }
}

/// A selection skin with a song list of seven slots, three on each side of
/// the cursor's, each row's text in a self-made bitmap font whose `a` and
/// `b` are solid red cells, over dark slot images, as the
/// `[skins.selection]` lines of `player.toml`.
fn title_selection_skin(fx: &Fixture) -> String {
    let skin = fx.base.join("title-skin");
    fs::create_dir_all(&skin).unwrap();
    write_png(&skin.join("s.png"), 64, 16);
    let file = fs::File::create(skin.join("f.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let texels: Vec<u8> = (0..16 * 16).flat_map(|_| [255, 0, 0, 255]).collect();
    e.write_header().unwrap().write_image_data(&texels).unwrap();
    let glyph = |id: u32| {
        format!(
            "char id={id} x=0 y=0 width=16 height=16 xoffset=0 yoffset=0 xadvance=16 page=0 chnl=15\n"
        )
    };
    fs::write(
        skin.join("f.fnt"),
        format!(
            "info face=\"t\" size=16 padding=0,0,0,0\n\
             common lineHeight=16 base=16 scaleW=16 scaleH=16 pages=1\n\
             page id=0 file=\"f.png\"\nchars count=2\n{}{}",
            glyph(97),
            glyph(98)
        ),
    )
    .unwrap();
    fs::write(
        skin.join("s.luaskin"),
        "local skin = { type = 5, name = \"t\", w = 1920, h = 1080 }
if not skin_config then return skin end
skin.source = { { id = \"s\", path = \"s.png\" } }
skin.font = { { id = \"f\", path = \"f.fnt\" } }
skin.image = { { id = \"b\", src = \"s\", x = 0, y = 0, w = 8, h = 8 } }
skin.imageset = { { id = \"set\", images = { \"b\", \"b\", \"b\", \"b\", \"b\", \"b\" } } }
skin.text = { { id = \"t\", font = \"f\", size = 30, ref = 10 } }
local function slots()
  local s = {}
  for i = 0, 6 do
    s[#s + 1] = { id = \"set\", dst = { { x = 1000, y = 900 - i * 100, w = 800, h = 80 } } }
  end
  return s
end
skin.songlist = { id = \"list\", center = 3, liston = slots(), listoff = slots(),
  text = { { id = \"t\", dst = { { x = 10, y = 10, w = 700, h = 40 } } } } }
skin.destination = { { id = \"list\", dst = { { x = 0, y = 0, w = 0, h = 0 } } } }
return skin
",
    )
    .unwrap();
    format!(
        "[skins.selection]\nroot = '{}'\nentry = 's.luaskin'\n",
        skin.display()
    )
}

/// The length of the cursor's row's text the capture `png` of
/// [`title_selection_skin`] shows: the middle slot's text lies in rows 287
/// to 307 of the 1280×720 capture (the slots 67 rows apart), and each
/// glyph is a red cell 20 pixels wide, so its widest red run in rows 270
/// to 320, over 20, is its length; 0 when it draws none.
fn cursor_title(png: &Path) -> usize {
    let mut reader = png::Decoder::new(BufReader::new(fs::File::open(png).unwrap()))
        .read_info()
        .unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut rgba).unwrap();
    let w = info.width as usize;
    let red = |x: usize, y: usize| {
        let p = &rgba[(y * w + x) * 4..][..3];
        p[0] > 200 && p[1] < 60 && p[2] < 60
    };
    let widest = (270..=320)
        .map(|y| (0..w).filter(|&x| red(x, y)).count())
        .max()
        .unwrap_or(0);
    (widest + 10) / 20
}

/// M-SEL-RING: the controller walks selection's lists (design.md "Play
/// Lifecycle", Selection, the ring and the cursor; "Input", menu input;
/// "Controller Play Loop", selection). Each chart's title is as many `a`s
/// as its place in the all-chart list (`a`, `b`, then folder `bbbbb`'s
/// `x` and `y`), and the selection skin draws the cursor's row in the
/// middle of its seven slots, so each capture reads the row under the
/// cursor by its text's length (a folder row's text is its name, five
/// letters). Each capture waits for the frame drawing the select screen's
/// update after the controller's presses. In the all-chart list the scratch's up step from the first
/// row wraps to the last and the down step from the last wraps to the
/// first; at Top (the all-charts row, the folder, `a`, `b`) the white key
/// 1 enters the folder on its first row, the black key 2 returns to Top
/// with the cursor on the folder's row again, and the up step from the
/// all-charts row wraps to the last row.
#[test]
fn matrix_selection_ring_and_folder() {
    let fx = Fixture::new();
    let _keep = KeepOnFailure::of(&fx, "matrix_selection_ring_and_folder");
    write_chart(&fx.library(), "a", "a");
    write_chart(&fx.library(), "b", "aa");
    write_chart(&fx.library().join("bbbbb"), "x", "aaa");
    write_chart(&fx.library().join("bbbbb"), "y", "aaaa");
    write_pad_device(&fx);
    write_player(&fx, &title_selection_skin(&fx));
    let pad = |presses: &str| format!("pad = {{ presses = [{presses}] }}");
    let up = "[\"scratch+\", 0, 50]";
    let down = "[\"scratch-\", 0, 50]";
    let shot = |k: usize| format!("capture = {{ select_at = 0, file = \"s{k}.png\" }}");
    let steps = [
        // Every chart listed, then the cursor on the list's first row.
        "cursor = { path = \"library/b/b.bms\" }".to_owned(),
        "cursor = { path = \"library/bbbbb/x/x.bms\" }".to_owned(),
        "cursor = { path = \"library/bbbbb/y/y.bms\" }".to_owned(),
        "cursor = { path = \"library/a/a.bms\" }".to_owned(),
        shot(0),
        // Up from the first row: the last.
        pad(up),
        shot(1),
        // Down from the last: the first.
        pad(down),
        shot(2),
        // Out to Top's all-charts row, then down onto the folder.
        pad("[\"key2\", 0, 50], [\"scratch-\", 300, 350]"),
        shot(3),
        // Into the folder, on its first row, and down.
        pad("[\"key1\", 0, 50]"),
        shot(4),
        pad(down),
        shot(5),
        // Back out onto the folder's row, then down onto `a`.
        pad("[\"key2\", 0, 50]"),
        shot(6),
        pad(down),
        shot(7),
        // Up past the folder and the all-charts row: Top's last row.
        pad("[\"scratch+\", 0, 50], [\"scratch+\", 300, 350], [\"scratch+\", 600, 650]"),
        shot(8),
        "quit = {}".to_owned(),
    ];
    let stdout = run_ok(&fx, &steps.iter().map(String::as_str).collect::<Vec<_>>());
    eprintln!("M-SEL-RING\n{stdout}");
    // The row under the cursor at each capture, by its text's length.
    let want = [1, 4, 1, 5, 3, 4, 5, 1, 2];
    let out = fx.base.join("out");
    for (k, w) in want.into_iter().enumerate() {
        assert_eq!(
            val(&values(&fx, &format!("s{k}.json")), "state"),
            "selection",
            "s{k}"
        );
        assert_eq!(cursor_title(&out.join(format!("s{k}.png"))), w, "s{k}");
    }
    // Nothing was chosen.
    assert!(lines(&stdout, "select: chose ").is_empty(), "{stdout}");
}
