//! Settings files, local records and the atomic write they share.

use std::fs;
use std::path::PathBuf;

use bms_model::{Lane, TimeUs};
use eval::{AxisBinding, AxisMode, Binding, ControlId, ScratchSettings, SourceProfile};
use game::sound_sets::SetRole;
use game::{
    Adjust, AssistSettings, BgaExpand, BgaMode, BgaSession, BgaSettings, Chain, Channel,
    ControlSettings, ControllerDevice, CoverSettings, DataRoot, DeviceSettings, FailureAction,
    HiSpeedReference, HiSpeedSettings, KeyConfig, KeyError, LaneKey, LaneOptionSetting, Language,
    LibrarySettings, LnModeSetting, LocalRecords, PlayerSettings, PlayerSettingsError, RecordSink,
    Role, ScoreTarget, ScratchConfig, Settings, SettingsError, SkinChoice, SkinChoices,
    SoundSettings, SpeedMode, Tuning, Volume, load_settings, save_settings, write_atomic,
};
use input::DeviceKind;
use input::hid::AxisCap;

fn temp_root() -> (tempfile::TempDir, DataRoot) {
    let dir = tempfile::Builder::new()
        .prefix("settings")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let root = DataRoot::new(dir.path().join("data"));
    (dir, root)
}

/// Settings with every field away from its default, each value distinct.
fn changed() -> Settings {
    Settings {
        device: DeviceSettings {
            version: 3,
            keyboard: KeyConfig {
                lanes: vec![
                    LaneKey {
                        control: 0x1e,
                        lane: 1,
                    },
                    LaneKey {
                        control: 0x39,
                        lane: 0,
                    },
                ],
                retry: Some(0x13),
                quit: None,
                start: Some(0x22),
                select: Some(0x23),
                aux_negative: Some(0x24),
                aux_positive: Some(0x25),
                scratch_positive: Some(0x39),
                scratch_negative: None,
            },
            controller: KeyConfig {
                lanes: vec![
                    LaneKey {
                        control: 7,
                        lane: 4,
                    },
                    LaneKey {
                        control: 9,
                        lane: 6,
                    },
                    // The X axis plays the scratch.
                    LaneKey {
                        control: 0x1_0030,
                        lane: 0,
                    },
                ],
                retry: None,
                quit: None,
                start: Some(11),
                ..KeyConfig::default()
            },
            controller_device: Some(ControllerDevice {
                vendor_id: 0x0A1B,
                product_id: 0x2C3D,
                interface: Some(7),
            }),
            input_offset_us: 4_500,
            audio_offset_us: -12_000,
            display_offset_us: 16_700,
            audio_device: Some("device-a".to_owned()),
            monitor: Some(r"\.\DISPLAY3".to_owned()),
            system_volume: 0.45,
            key_volume: 0.2,
            background_volume: 0.999,
            scratch: ScratchConfig {
                relative: None,
                wrap: Some(1_024),
                press_threshold: 5,
                hold_threshold: 3,
                release_after_us: 80_000,
                menu_reversed: true,
                adjust_reversed: true,
                adjust_counts_per_step: Some(16),
            },
            queued_periods: 3,
            library: LibrarySettings {
                roots: vec![r"D:\BMS".to_owned(), "songs/new".to_owned()],
            },
            speculation: Some(false),
        },
        player: PlayerSettings {
            assist: AssistSettings {
                expand_judge: true,
                no_mine: true,
                ..AssistSettings::default()
            },
            ln_mode: game::LnModeSetting::Ln,
            version: game::PLAYER_SETTINGS_VERSION,
            preset: "wide".to_owned(),
            displayed_gauge: 1,
            on_failure: FailureAction::PlayToEnd,
            gauge_shift_floor: game::GaugeShiftFloor::Easy,
            language: Language::Ja,
            target: ScoreTarget::AaaMinus,
            lane_option: LaneOptionSetting::SRandom,
            hispeed: HiSpeedSettings {
                mode: SpeedMode::Classic,
                reference: HiSpeedReference::Maximum,
                classic_hispeed_x100: 235,
                classic_step_x100: 10,
                floating_step_x100: 25,
                green_target: 280,
            },
            covers: CoverSettings {
                sudden: 120,
                sudden_on: true,
                lift: 80,
                lift_on: true,
                hidden: 40,
                hidden_on: true,
            },
            skins: SkinChoices {
                play: Some(play_choice()),
                ..SkinChoices::default()
            },
            sounds: SoundSettings {
                sound_root: Some(absolute("sets/sound")),
                bgm_root: Some(PathBuf::new()),
                loop_result: true,
            },
            bga: BgaSettings {
                mode: BgaMode::Autoplay,
                expand: BgaExpand::Full,
            },
            controls: ControlSettings { quit_hold_ms: 750 },
        },
    }
}

/// Writes `player.toml` under `root` as `version = 2` and `text`.
fn write_player(root: &DataRoot, text: impl AsRef<str>) -> std::io::Result<()> {
    fs::write(
        root.player_settings(),
        format!("version = 2\n{}", text.as_ref()),
    )
}

/// An absolute path on this system ending in `tail`.
fn absolute(tail: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"D:\").join(tail)
    } else {
        PathBuf::from("/").join(tail)
    }
}

/// ST23: `[sounds]` takes absolute roots; an empty one finds no set of its
/// kind and an absent one is the data root's folder; a relative root and an
/// unknown key are refused naming the table and key; a file without
/// `[sounds]` writes none back.
#[test]
fn sounds_load_and_refuse_by_table_and_key() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    let load = |text: &str| {
        write_player(&root, text).unwrap();
        Settings::load(&root)
    };
    let sets = absolute("sets/sound");
    let bgm = absolute("sets/bgm");
    let text = format!(
        "[sounds]\nsound_root = '{}'\nbgm_root = '{}'\n",
        sets.display(),
        bgm.display()
    );
    let s = load(&text).unwrap();
    assert_eq!(s.player.sounds.root(SetRole::Sound, &root), Some(sets));
    assert_eq!(s.player.sounds.root(SetRole::Bgm, &root), Some(bgm));
    save_settings(&root.player_settings(), &s.player).unwrap();
    assert_eq!(Settings::load(&root).unwrap().player, s.player);

    let s = load("[sounds]\nsound_root = ''\n").unwrap();
    assert_eq!(s.player.sounds.root(SetRole::Sound, &root), None);
    assert_eq!(s.player.sounds.root(SetRole::Bgm, &root), Some(root.bgm()));
    let s = load("").unwrap();
    assert_eq!(s.player.sounds, SoundSettings::default());
    assert_eq!(
        s.player.sounds.root(SetRole::Sound, &root),
        Some(root.sound())
    );
    save_settings(&root.player_settings(), &s.player).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(!text.contains("sounds"), "{text}");

    for (text, says) in [
        (
            "[sounds]\nsound_root = 'rel'\n",
            "player.toml: [sounds] sound_root 'rel' is not an absolute path",
        ),
        (
            "[sounds]\nbgm_root = 'a/b'\n",
            "player.toml: [sounds] bgm_root 'a/b' is not an absolute path",
        ),
        (
            "[sounds]\nvolume = 1\n",
            "player.toml: [sounds] has no key volume;",
        ),
    ] {
        match load(text) {
            Err(e @ SettingsError::InvalidPlayer(_)) => {
                let e = Chain(&e).to_string();
                assert!(e.contains(says), "{e} lacks {says}");
            }
            other => panic!("{other:?} for {text}"),
        }
    }
}

/// C27-5 (design.md "Settings Files"): `[sounds] loop_result` reads as
/// written, is `false` when absent, is written back only when `true`, and
/// leaves an unknown `[sounds]` key refused.
#[test]
fn loop_result_reads_and_defaults_to_false() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    let load = |text: &str| {
        write_player(&root, text).unwrap();
        Settings::load(&root)
    };
    let on = load("[sounds]\nloop_result = true\n").unwrap();
    assert!(on.player.sounds.loop_result);
    assert!(!on.player.sounds.is_default());
    save_settings(&root.player_settings(), &on.player).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(text.contains("loop_result = true"), "{text}");
    assert_eq!(Settings::load(&root).unwrap().player, on.player);

    let absent = load("[sounds]\nsound_root = ''\n").unwrap();
    assert!(!absent.player.sounds.loop_result);
    assert!(!SoundSettings::default().loop_result);
    let off = load("[sounds]\nloop_result = false\n").unwrap();
    assert!(off.player.sounds.is_default());
    save_settings(&root.player_settings(), &off.player).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(!text.contains("sounds"), "{text}");

    match load("[sounds]\nloop_result = true\nloop_select = true\n") {
        Err(e @ SettingsError::InvalidPlayer(_)) => {
            let e = Chain(&e).to_string();
            assert!(
                e.contains("[sounds] has no key loop_select;"),
                "{e} lacks the key"
            );
        }
        other => panic!("{other:?}"),
    }
}

/// A play skin's choice with an option and a file choice.
fn play_choice() -> SkinChoice {
    SkinChoice {
        root: r"D:\skins\Mine".into(),
        entry: "play/play7.luaskin".to_owned(),
        options: [("Lane cover".to_owned(), "On".to_owned())].into(),
        files: [("Background".to_owned(), "bg2.png".to_owned())].into(),
    }
}

/// `[skins.play]` as a person writes it reads as its choice; an unknown
/// key in a kind's table, or in `[skins]`, is refused naming it; an empty
/// root, and an entry that is empty, absolute, drive-relative, UNC,
/// verbatim, a stream, or climbs out of the folder, are refused naming
/// the table and key; a file without `[skins]` chooses no skin.
#[test]
fn skin_choices_load_and_refuse_by_table_and_key() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    let load = |text: &str| {
        write_player(&root, text).unwrap();
        Settings::load(&root)
    };
    let s = load(
        "[skins.play]\nroot = 'D:\\skins\\Mine'\nentry = 'play/play7.luaskin'\n\
         options = { \"Lane cover\" = \"On\" }\nfiles = { \"Background\" = \"bg2.png\" }\n",
    )
    .unwrap();
    assert_eq!(s.player.skins.play, Some(play_choice()));
    assert_eq!(
        [
            &s.player.skins.selection,
            &s.player.skins.decision,
            &s.player.skins.result
        ],
        [&None; 3]
    );
    // Only the two keys it needs; the other kinds have the same shape.
    let s = load("[skins.result]\nroot = 'D:/r'\nentry = 'a/../r.json'\n").unwrap();
    let result = s.player.skins.result.unwrap();
    assert_eq!(
        (result.entry.as_str(), result.options.len()),
        ("a/../r.json", 0)
    );
    assert!(s.player.skins.play.is_none());

    for (text, table, key) in [
        (
            "[skins.play]\nroot = 'D:/s'\nentry = 'a.json'\ncolour = 1\n",
            "skins.play",
            "colour",
        ),
        (
            "[skins.result]\nroot = 'D:/s'\nentry = 'a.json'\nroots = 'x'\n",
            "skins.result",
            "roots",
        ),
        (
            "[skins.menu]\nroot = 'D:/s'\nentry = 'a.json'\n",
            "skins",
            "menu",
        ),
    ] {
        match load(text) {
            Err(e @ SettingsError::InvalidPlayer(PlayerSettingsError::SkinKey { .. })) => {
                let e = Chain(&e).to_string();
                assert!(
                    e.contains(&format!("player.toml: [{table}] has no key {key};")),
                    "{e}"
                );
            }
            other => panic!("{other:?} for {text}"),
        }
    }
    for (kind, key, value, says) in [
        ("play", "root", "", "[skins.play] root '' is empty"),
        ("play", "entry", "", "[skins.play] entry '' is empty"),
        (
            "decision",
            "entry",
            "/play.json",
            "is not a name relative to root",
        ),
        (
            "play",
            "entry",
            "\\\\play.json",
            "is not a name relative to root",
        ),
        (
            "play",
            "entry",
            "C:\\\\s\\\\play.json",
            "is not a name relative to root",
        ),
        (
            "play",
            "entry",
            "C:play.json",
            "is not a name relative to root",
        ),
        (
            "play",
            "entry",
            "\\\\\\\\server\\\\s\\\\play.json",
            "is not a name relative to root",
        ),
        (
            "play",
            "entry",
            "\\\\\\\\?\\\\C:\\\\play.json",
            "is not a name relative to root",
        ),
        (
            "play",
            "entry",
            "play.json:stream",
            "is not a name relative to root",
        ),
        // A NUL, escaped in the TOML text.
        (
            "play",
            "entry",
            "play\\u0000.json",
            "is not a name relative to root",
        ),
        ("selection", "entry", "../play.json", "leads out of root"),
        ("play", "entry", "a/../../play.json", "leads out of root"),
        (
            "play",
            "entry",
            "a\\\\..\\\\..\\\\play.json",
            "leads out of root",
        ),
    ] {
        let root_line = if key == "root" {
            format!("root = \"{value}\"")
        } else {
            "root = 'D:/s'".to_owned()
        };
        let entry_line = if key == "entry" {
            format!("entry = \"{value}\"")
        } else {
            "entry = 'a.json'".to_owned()
        };
        let text = format!("[skins.{kind}]\n{root_line}\n{entry_line}\n");
        match load(&text) {
            Err(e @ SettingsError::InvalidPlayer(PlayerSettingsError::Skin { .. })) => {
                let e = Chain(&e).to_string();
                assert!(e.contains(&format!("[skins.{kind}] {key} ")), "{e}");
                assert!(e.contains(says), "{e} lacks {says}");
            }
            other => panic!("{other:?} for {text}"),
        }
    }
    // Without `[skins]`, no kind has a skin, and none is written back.
    let s = load("preset = \"tapestry\"\n").unwrap();
    assert_eq!(s.player.skins, SkinChoices::default());
    save_settings(&root.player_settings(), &s.player).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(!text.contains("skins"), "{text}");
}

#[test]
fn missing_files_give_the_defaults() {
    let (_dir, root) = temp_root();
    let s = Settings::load(&root).unwrap();
    assert_eq!(s.device, DeviceSettings::default());
    assert!(!s.device.scratch.menu_reversed);
    assert_eq!(s.player, PlayerSettings::default());
    assert_eq!(s.player.preset, "beatoraja-style");
}

#[test]
fn device_and_player_settings_round_trip() {
    let (_dir, root) = temp_root();
    let s = changed();
    s.save(&root).unwrap();
    assert_eq!(Settings::load(&root).unwrap(), s);
    // Only the two files: no temporary file is left behind.
    let mut names: Vec<String> = fs::read_dir(root.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["device.toml", "player.toml"]);
    // A hand-written file in the same units reads the same.
    write_player(
        &root,
        "preset = \"wide\"\ndisplayed_gauge = 1\non_failure = \"play-to-end\"\n\
         gauge_shift_floor = \"easy\"\n\
         target = \"aaa-\"\nlane_option = \"s-random\"\n\
         [hispeed]\nmode = \"classic\"\nreference = \"max\"\nclassic_hispeed_x100 = 235\n\
         classic_step_x100 = 10\nfloating_step_x100 = 25\ngreen_target = 280\n\
         [covers]\nsudden = 120\nsudden_on = true\nlift = 80\nlift_on = true\n\
         hidden = 40\nhidden_on = true\n\
         [skins.play]\nroot = 'D:\\skins\\Mine'\nentry = 'play/play7.luaskin'\n\
         options = { \"Lane cover\" = \"On\" }\nfiles = { \"Background\" = \"bg2.png\" }\n\
         [bga]\nmode = \"autoplay\"\nexpand = \"full\"\n\
         [controls]\nquit_hold_ms = 750\n\
         [assist]\nexpand_judge = true\nno_mine = true\n\
         [sounds]\nbgm_root = ''\nloop_result = true\n"
            .to_owned()
            + &format!("sound_root = '{}'\n", absolute("sets/sound").display()),
    )
    .unwrap();
    assert_eq!(Settings::load(&root).unwrap().player, s.player);
    // `[library] roots` as a person writes it; an unknown key in the table
    // is refused like any other.
    fs::write(
        root.device_settings(),
        "version = 3\n[library]\nroots = ['D:\\BMS', \"songs/new\"]\n",
    )
    .unwrap();
    assert_eq!(
        Settings::load(&root).unwrap().device.library,
        s.device.library
    );
    // The scratch's menu direction as a person writes it; absent, it is
    // not reversed.
    fs::write(
        root.device_settings(),
        "version = 3\n[scratch]\nmenu_reversed = true\n",
    )
    .unwrap();
    assert!(Settings::load(&root).unwrap().device.scratch.menu_reversed);
    fs::write(
        root.device_settings(),
        "version = 3\n[scratch]\npress_threshold = 5\n",
    )
    .unwrap();
    assert!(!Settings::load(&root).unwrap().device.scratch.menu_reversed);
    fs::write(
        root.device_settings(),
        "version = 3\n[library]\nroot = 'D:\\BMS'\n",
    )
    .unwrap();
    assert!(matches!(
        load_settings::<DeviceSettings>(&root.device_settings()),
        Err(SettingsError::Parse(e)) if e.message().contains("root")
    ));
    s.save(&root).unwrap();

    // The settings keys' values, stepped and written as the game does at
    // the end of a play, come back the same: volume down once (key 20 − 5
    // = 15 %, background 99.9, rounded to 100, − 5 = 95 %, the system
    // volume untouched), display offset up once (16.7 + 1 = 17.7 ms) and
    // input offset down three times (4.5 − 3 = 1.5 ms).
    let mut t = Tuning::of(&s);
    for a in [
        Adjust::VolumeDown,
        Adjust::DisplayOffsetUp,
        Adjust::InputOffsetDown,
        Adjust::InputOffsetDown,
        Adjust::InputOffsetDown,
    ] {
        t = t.adjust(a);
    }
    let mut stepped = s.clone();
    t.apply_to(&mut stepped);
    stepped.save(&root).unwrap();
    let back = Settings::load(&root).unwrap();
    assert_eq!(back, stepped);
    assert_eq!(back.device.key_volume, 0.15);
    assert_eq!(back.device.background_volume, 0.95);
    assert_eq!(back.device.system_volume.to_bits(), 0.45f32.to_bits());
    assert_eq!(back.device.display_offset_us, 17_700);
    assert_eq!(back.device.input_offset_us, 1_500);
    // Everything else is as it was.
    assert_eq!(back.device.keyboard, s.device.keyboard);
    assert_eq!(back.device.controller, s.device.controller);
    assert_eq!(back.device.controller_device, s.device.controller_device);
    assert_eq!(back.device.audio_offset_us, -12_000);
    assert_eq!(back.player, s.player);
    // Read back, a volume is what was written, with no write intent.
    let loaded = |v: Volume| Volume { intent: false, ..v };
    assert_eq!(
        Tuning::of(&back),
        Tuning {
            system: loaded(t.system),
            key: loaded(t.key),
            background: loaded(t.background),
            ..t
        }
    );
}

#[test]
fn unreadable_settings_are_errors_not_defaults() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    write_player(&root, "displayed_gauge = \"fast\"").unwrap();
    assert!(matches!(
        load_settings::<PlayerSettings>(&root.player_settings()),
        Err(SettingsError::Parse(_))
    ));
    write_player(&root, "volume = 3\n").unwrap();
    assert!(matches!(
        load_settings::<PlayerSettings>(&root.player_settings()),
        Err(SettingsError::Parse(e)) if e.message().contains("volume")
    ));
    // A directory where the file should be.
    fs::create_dir_all(root.device_settings()).unwrap();
    assert!(matches!(
        load_settings::<DeviceSettings>(&root.device_settings()),
        Err(SettingsError::Io { .. })
    ));
    assert!(matches!(
        save_settings(&root.device_settings(), &DeviceSettings::default()),
        Err(SettingsError::Io { .. })
    ));
}

#[test]
fn key_config_gives_profiles_and_recorded_controls() {
    let s = changed().device;
    // START, SELECT and the auxiliary keys are recorded; the scratch's
    // direction is its lane key already.
    assert_eq!(
        s.keyboard.recorded(),
        [0x1e, 0x39, 0x13, 0x22, 0x23, 0x24, 0x25].map(ControlId)
    );
    assert_eq!(s.controller.recorded(), [7, 9, 0x1_0030, 11].map(ControlId));
    // The controller declares X with 255 values; the file's 1024 wins.
    let declared = vec![AxisCap {
        control: ControlId(0x1_0030),
        relative: false,
        wrap: 255,
        min: 0,
        max: 254,
        bits: 16,
        signed: false,
    }];
    let kinds = [DeviceKind::Controller, DeviceKind::Keyboard];
    let profile = s.profile(&kinds, std::slice::from_ref(&declared));
    // The menu direction never reaches play: with it either way the
    // evaluator reads the same profile, so it converts the same presses
    // and the record is the same, and the input thread counts against the
    // same range.
    assert!(s.scratch.menu_reversed);
    let mut forward = s.clone();
    forward.scratch.menu_reversed = false;
    assert_eq!(
        forward.profile(&kinds, std::slice::from_ref(&declared)),
        profile
    );
    assert_eq!(
        forward.scratch.range(&declared[0]),
        s.scratch.range(&declared[0])
    );
    let lane = |n| Lane::new(n).unwrap();
    assert_eq!(
        profile.sources,
        vec![
            SourceProfile {
                input_offset: TimeUs(4_500),
                bindings: vec![
                    Binding {
                        control: ControlId(7),
                        lane: lane(4)
                    },
                    Binding {
                        control: ControlId(9),
                        lane: lane(6)
                    },
                ],
                axes: vec![AxisBinding {
                    control: ControlId(0x1_0030),
                    lane: lane(0),
                    scratch: ScratchSettings {
                        mode: AxisMode::Absolute { wrap: 1_024 },
                        press_threshold: 5,
                        hold_threshold: 3,
                        release_after_us: 80_000,
                    },
                }],
            },
            SourceProfile {
                input_offset: TimeUs(4_500),
                bindings: vec![
                    Binding {
                        control: ControlId(0x1e),
                        lane: lane(1)
                    },
                    Binding {
                        control: ControlId(0x39),
                        lane: lane(0)
                    },
                ],
                axes: Vec::new(),
            },
        ]
    );
    // A lane the game does not have binds nothing.
    let mut keys = s.keyboard;
    keys.lanes.push(LaneKey {
        control: 0x50,
        lane: 8,
    });
    assert_eq!(keys.bindings(DeviceKind::Keyboard).len(), 2);
    // A keyboard has no axes: a scan code that looks like one is a key.
    keys.lanes.push(LaneKey {
        control: 0x1_0031,
        lane: 2,
    });
    assert_eq!(keys.bindings(DeviceKind::Keyboard).len(), 3);
    assert_eq!(
        keys.axes(DeviceKind::Keyboard, &ScratchConfig::default(), &[]),
        []
    );
}

#[test]
fn scratch_settings_resolve_from_the_device_unless_set() {
    let cap = |relative, wrap: u32| AxisCap {
        control: ControlId(0x1_0030),
        relative,
        wrap,
        min: 0,
        max: i32::try_from(wrap).unwrap() - 1,
        bits: 16,
        signed: false,
    };
    let auto = ScratchConfig::default();
    let mode = |c: &ScratchConfig, declared: Option<AxisCap>| c.settings(declared.as_ref()).mode;
    // Nothing declared: the defaults.
    assert_eq!(auto.settings(None), ScratchSettings::DEFAULT);
    // A 0..254 axis has 255 values a revolution, a 16-bit one 65536.
    assert_eq!(
        mode(&auto, Some(cap(false, 255))),
        AxisMode::Absolute { wrap: 255 }
    );
    assert_eq!(
        mode(&auto, Some(cap(false, 65_536))),
        AxisMode::Absolute { wrap: 65_536 }
    );
    assert_eq!(mode(&auto, Some(cap(true, 0))), AxisMode::Relative);
    // The file overrides each.
    let set = ScratchConfig {
        relative: Some(false),
        wrap: Some(300),
        ..auto
    };
    assert_eq!(
        mode(&set, Some(cap(true, 0))),
        AxisMode::Absolute { wrap: 300 }
    );
    let relative = ScratchConfig {
        relative: Some(true),
        ..auto
    };
    assert_eq!(mode(&relative, Some(cap(false, 255))), AxisMode::Relative);
    // The thresholds always come from the file.
    let s = ScratchConfig {
        press_threshold: 7,
        ..auto
    }
    .settings(Some(&cap(false, 255)));
    assert_eq!(s.press_threshold, 7);
}

#[test]
fn scratch_range_is_the_one_its_conversion_uses() {
    let cap = |relative, min, max| AxisCap {
        control: ControlId(0x1_0030),
        relative,
        wrap: if relative {
            0
        } else {
            u32::try_from(max - min + 1).unwrap()
        },
        min,
        max,
        bits: 16,
        signed: min < 0,
    };
    let auto = ScratchConfig::default();
    let wrap = |w| ScratchConfig {
        wrap: Some(w),
        ..auto
    };
    // As declared, unless the file sets a revolution.
    assert_eq!(auto.range(&cap(false, 3, 200)), Some((3, 200)));
    assert_eq!(auto.range(&cap(true, 0, 0)), None);
    assert_eq!(wrap(256).range(&cap(false, 3, 200)), Some((0, 255)));
    assert_eq!(wrap(1_024).range(&cap(false, -100, 100)), Some((-512, 511)));
    // A revolution of 0 does not wrap, and a relative axis has no range,
    // whichever way it is relative.
    assert_eq!(wrap(0).range(&cap(false, 3, 200)), None);
    let relative = ScratchConfig {
        relative: Some(true),
        ..auto
    };
    assert_eq!(relative.range(&cap(false, 3, 200)), None);
    // Set absolute: the declared relative axis has no declared revolution,
    // so only a set one gives it a range.
    let absolute = ScratchConfig {
        relative: Some(false),
        ..auto
    };
    assert_eq!(absolute.range(&cap(true, 0, 0)), None);
    let absolute_300 = ScratchConfig {
        wrap: Some(300),
        ..absolute
    };
    assert_eq!(absolute_300.range(&cap(true, 0, 0)), Some((0, 299)));
}

#[test]
fn default_key_config_binds_every_lane_once() {
    let keys = DeviceSettings::default().keyboard;
    let mut lanes: Vec<u8> = keys.lanes.iter().map(|k| k.lane).collect();
    lanes.sort_unstable();
    assert_eq!(lanes, [0, 1, 2, 3, 4, 5, 6, 7]);
    let mut controls: Vec<u32> = keys.lanes.iter().map(|k| k.control).collect();
    controls.extend(keys.retry);
    controls.extend(keys.quit);
    controls.sort_unstable();
    controls.dedup();
    assert_eq!(controls.len(), 10);
}

#[test]
fn failed_rename_leaves_no_temporary_file() {
    let (dir, _root) = temp_root();
    // The target is a directory holding a file, so the rename fails.
    let target = dir.path().join("target");
    fs::create_dir_all(target.join("inside")).unwrap();
    assert!(write_atomic(&target, b"bytes").is_err());
    assert_eq!(names(dir.path()), ["target"]);
    // Without its directory, nothing is written.
    assert!(write_atomic(&dir.path().join("missing").join("file"), b"bytes").is_err());
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn two_writers_never_replace_each_others_records() {
    let (_dir, root) = temp_root();
    let rec = |writer: usize, i: usize| replay::PlayRecord {
        versions: replay::Versions {
            app: format!("writer {writer} play {i}"),
            ..sample().versions
        },
        ..sample()
    };
    let saved: Vec<Vec<std::path::PathBuf>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..2)
            .map(|w| {
                let dir = root.records();
                s.spawn(move || {
                    let mut records = LocalRecords::new(dir);
                    (0..25)
                        .map(|i| records.save(&rec(w, i)).unwrap().path)
                        .collect()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut all: Vec<_> = saved.concat();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 50);
    // Each file holds the record its writer saved there.
    for (w, paths) in saved.iter().enumerate() {
        for (i, path) in paths.iter().enumerate() {
            assert_eq!(fs::read(path).unwrap(), replay::encode(&rec(w, i)));
        }
    }
    let dir = all[0].parent().unwrap();
    assert_eq!(names(dir).len(), 50);
    // Each writer numbers after the highest it sees; two saved in the same
    // moment may share a number, never a name.
    for paths in &saved {
        let numbers: Vec<u64> = paths
            .iter()
            .map(|p| number(p.file_name().unwrap().to_str().unwrap()))
            .collect();
        assert!(numbers.is_sorted_by(|a, b| a < b), "{numbers:?}");
        assert!(
            numbers.iter().all(|&n| (1..=50).contains(&n)),
            "{numbers:?}"
        );
    }
}

#[test]
fn a_record_numbered_last_leaves_no_number_to_save_under() {
    let (_dir, root) = temp_root();
    let mut records = LocalRecords::new(root.records());
    let first = records.save(&sample()).unwrap().path;
    let dir = first.parent().unwrap().to_owned();
    fs::rename(&first, dir.join(format!("{}.tprl", u64::MAX))).unwrap();
    assert!(matches!(
        records.save(&sample()),
        Err(game::SaveError::Io(game::IoFailure {
            kind: std::io::ErrorKind::Other,
            ..
        }))
    ));
    assert_eq!(names(&dir).len(), 1);
}

/// A record file's number: its name up to its id.
fn number(name: &str) -> u64 {
    let stem = name.trim_end_matches(".tprl");
    stem.split_once('-')
        .map_or(stem, |(n, _)| n)
        .parse()
        .unwrap()
}

/// Deleting the newest record gives its number again with a new random id:
/// an identical play saved then lands at a new path, so it counts as another
/// play (design.md "Personal Bests").
#[test]
fn a_deleted_record_gets_a_new_name() {
    let (_dir, root) = temp_root();
    let mut records = LocalRecords::new(root.records());
    records.save(&sample()).unwrap();
    let newest = records.save(&sample()).unwrap().path;
    fs::remove_file(&newest).unwrap();
    let again = records.save(&sample()).unwrap().path;
    assert_ne!(again, newest);
    let name = |p: &std::path::Path| p.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(number(&name(&again)), 2);
    assert_eq!(fs::read(&again).unwrap(), replay::encode(&sample()));
}

#[test]
fn records_are_numbered_per_chart() {
    let (_dir, root) = temp_root();
    let mut records = LocalRecords::new(root.records());
    let rec = |sha: u8| replay::PlayRecord {
        chart: replay::ChartRecord {
            identity: bms_model::ChartIdentity {
                sha256: [sha; 32],
                ..Default::default()
            },
            ..Default::default()
        },
        ..sample()
    };
    let a1 = records.save(&rec(0xab)).unwrap();
    // Files that are not numbered records do not count.
    let dir = a1.path.parent().unwrap().to_owned();
    fs::write(dir.join("notes.txt"), b"x").unwrap();
    fs::write(dir.join("7.tmp"), b"x").unwrap();
    let a2 = records.save(&rec(0xab)).unwrap();
    let b1 = records.save(&rec(0xcd)).unwrap();
    let name = |p: &std::path::Path| p.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(number(&name(&a1.path)), 1);
    assert_eq!(number(&name(&a2.path)), 2);
    assert_eq!(number(&name(&b1.path)), 1);
    assert_eq!(dir.file_name().unwrap().to_str().unwrap(), "ab".repeat(32));
    // A number beyond a gap continues from the highest.
    fs::write(dir.join("9-1.tprl"), b"x").unwrap();
    assert_eq!(number(&name(&records.save(&rec(0xab)).unwrap().path)), 10);
}

fn sample() -> replay::PlayRecord {
    replay::PlayRecord {
        assist: Default::default(),
        ln_mode: bms_model::LnMode::Ln,
        start_tuning: Some(replay::StartTuning::default()),
        versions: replay::Versions {
            evaluator: 1,
            app: "test".to_owned(),
            provenance: replay::BuildProvenance::Development,
        },
        chart: replay::ChartRecord::default(),
        preset: replay::PresetRecord::of(&rules::tapestry()),
        session_policy: "default".to_owned(),
        devices: replay::DeviceRecord {
            sources: Vec::new(),
            audio_offset: TimeUs(0),
            display_offset: TimeUs(0),
            wake: replay::WakePolicy::Timer {
                heartbeat_us: 1_000,
            },
        },
        play_type: replay::PlayType::Full,
        speed: bms_model::Speed::NORMAL,
        start: eval::InputStart::default(),
        events: Vec::new(),
        arrivals: Vec::new(),
        status: replay::Status {
            end: replay::EndStatus::PlayedToEnd,
            finalized: TimeUs(0),
            incomplete: replay::Incomplete::default(),
        },
    }
}

/// Writes both files and loads them as the game does.
fn load_written(
    device: &DeviceSettings,
    player: &PlayerSettings,
) -> Result<Settings, SettingsError> {
    let (_dir, root) = temp_root();
    save_settings(&root.device_settings(), device).unwrap();
    save_settings(&root.player_settings(), player).unwrap();
    Settings::load(&root)
}

#[track_caller]
fn assert_invalid(device: &DeviceSettings, player: &PlayerSettings, says: &str) {
    assert_invalid_all(device, player, &[says]);
}

/// Loads once; the refusal holds every piece of `says`.
#[track_caller]
fn assert_invalid_all(device: &DeviceSettings, player: &PlayerSettings, says: &[&str]) {
    match load_written(device, player) {
        Err(e @ (SettingsError::InvalidDevice(_) | SettingsError::InvalidPlayer(_))) => {
            let e = Chain(&e).to_string();
            for s in says {
                assert!(e.contains(s), "{e} lacks {s}");
            }
        }
        other => panic!("{other:?} for {says:?}"),
    }
}

fn with(f: impl Fn(&mut DeviceSettings)) -> DeviceSettings {
    let mut d = DeviceSettings::default();
    f(&mut d);
    d
}

fn lane_key(lane: u8) -> u32 {
    DeviceSettings::default()
        .keyboard
        .lanes
        .iter()
        .find(|k| k.lane == lane)
        .unwrap()
        .control
}

fn set_lane(d: &mut DeviceSettings, lane: u8, control: u32) {
    d.keyboard
        .lanes
        .iter_mut()
        .find(|k| k.lane == lane)
        .unwrap()
        .control = control;
}

#[test]
fn key_configs_that_reuse_a_control_or_bind_a_reserved_key_are_refused_on_load() {
    let player = PlayerSettings::default();
    assert!(load_written(&DeviceSettings::default(), &player).is_ok());

    // One key on two lanes, on a lane and retry, on a lane and quit, and
    // on retry and quit.
    let cases = [
        (
            with(|d| set_lane(d, 5, lane_key(2))),
            KeyError::Overlap {
                control: lane_key(2),
                first: Role::Lane(2),
                second: Role::Lane(5),
            },
        ),
        (
            with(|d| d.keyboard.retry = Some(lane_key(3))),
            KeyError::Overlap {
                control: lane_key(3),
                first: Role::Lane(3),
                second: Role::Retry,
            },
        ),
        (
            with(|d| d.keyboard.quit = Some(lane_key(0))),
            KeyError::Overlap {
                control: lane_key(0),
                first: Role::Lane(0),
                second: Role::Quit,
            },
        ),
        (
            with(|d| d.keyboard.quit = d.keyboard.retry),
            KeyError::Overlap {
                control: 0x0e,
                first: Role::Retry,
                second: Role::Quit,
            },
        ),
    ];
    for (d, e) in &cases {
        assert_eq!(d.keyboard.check(DeviceKind::Keyboard), Err(*e));
        assert_invalid_all(
            d,
            &player,
            &["device.toml: keyboard key config", "is bound to both"],
        );
    }

    // The settings keys F1 (first) and F8 (last), the overlay key F9, the
    // preset keys F11 and F12 (also the keep key), as a lane, retry and
    // quit; F10 is free.
    let reserved = [
        (with(|d| set_lane(d, 1, 0x3b)), 0x3b, "hi-speed"),
        (
            with(|d| d.keyboard.retry = Some(0x42)),
            0x42,
            "input offset",
        ),
        (
            with(|d| d.keyboard.quit = Some(0x58)),
            0x58,
            "keeping a binding",
        ),
        (
            with(|d| d.keyboard.retry = Some(0x57)),
            0x57,
            "is reserved for the previous play preset",
        ),
        (with(|d| set_lane(d, 3, 0x58)), 0x58, "the next play preset"),
        (
            with(|d| set_lane(d, 4, 0x43)),
            0x43,
            "is reserved for the measurement overlay",
        ),
    ];
    for (d, control, what) in &reserved {
        assert!(matches!(
            d.keyboard.check(DeviceKind::Keyboard),
            Err(KeyError::Reserved { control: c, .. }) if c == *control
        ));
        assert_invalid(d, &player, what);
    }
    assert!(load_written(&with(|d| set_lane(d, 1, 0x44)), &player).is_ok());

    // A lane the game does not have.
    let lane_8 = with(|d| d.keyboard.lanes[0].lane = 8);
    assert_eq!(
        lane_8.keyboard.check(DeviceKind::Keyboard),
        Err(KeyError::NoSuchLane(8))
    );
    assert_invalid(&lane_8, &player, "lane 8 does not exist");

    // Controllers: lanes may use any control, F1's and F12's numbers
    // included, but not one control twice, and never retry or quit.
    let pad = |lanes: &[(u32, u8)], retry, quit| {
        with(|d| {
            d.controller = KeyConfig {
                lanes: lanes
                    .iter()
                    .map(|&(control, lane)| LaneKey { control, lane })
                    .collect(),
                retry,
                quit,
                ..KeyConfig::default()
            };
            d.controller_device = Some(ControllerDevice {
                vendor_id: 1,
                product_id: 2,
                interface: None,
            });
        })
    };
    assert!(load_written(&pad(&[(0x3b, 1), (0x58, 2)], None, None), &player).is_ok());
    assert_invalid(
        &pad(&[(4, 1), (4, 6)], None, None),
        &player,
        "device.toml: controller key config: control 0x4 is bound to both key 1 and key 6",
    );
    assert_invalid(
        &pad(&[(4, 1)], Some(5), None),
        &player,
        "retry takes keyboard keys only",
    );
    assert_invalid(
        &pad(&[(4, 1)], None, Some(6)),
        &player,
        "quit takes keyboard keys only",
    );
}

#[test]
fn controller_bindings_without_their_controller_are_refused_on_load() {
    let player = PlayerSettings::default();
    let bound = |d: &mut DeviceSettings| {
        d.controller.lanes = vec![LaneKey {
            control: 3,
            lane: 2,
        }];
    };
    assert_invalid(
        &with(bound),
        &player,
        "device.toml: controller key config: it does not say which controller it belongs to; run `tapestry keys` again",
    );
    let named = with(|d| {
        bound(d);
        d.controller_device = Some(ControllerDevice {
            vendor_id: 0x4E5F,
            product_id: 0x6A7B,
            interface: None,
        });
    });
    assert_eq!(load_written(&named, &player).unwrap().device, named);
}

#[test]
fn settings_outside_their_ranges_are_refused_on_load() {
    let player = PlayerSettings::default();
    let device = DeviceSettings::default();
    // The edges load; one step past each does not.
    for ok in [
        with(|d| d.input_offset_us = 1_000_000),
        with(|d| d.input_offset_us = -1_000_000),
        with(|d| d.display_offset_us = 1_000_000),
        with(|d| d.display_offset_us = -1_000_000),
        with(|d| d.system_volume = 0.0),
        with(|d| d.system_volume = 1.0),
        with(|d| d.key_volume = 0.0),
        with(|d| d.key_volume = 1.0),
        with(|d| d.background_volume = 0.0),
        with(|d| d.background_volume = 1.0),
        with(|d| d.queued_periods = 2),
        with(|d| d.queued_periods = 3),
    ] {
        assert!(load_written(&ok, &player).is_ok(), "{ok:?}");
    }
    let refused = [
        (
            with(|d| d.input_offset_us = 1_000_001),
            "input_offset_us 1000001",
        ),
        (
            with(|d| d.input_offset_us = -1_000_001),
            "input_offset_us -1000001",
        ),
        (
            with(|d| d.display_offset_us = 1_000_001),
            "display_offset_us 1000001",
        ),
        (
            with(|d| d.display_offset_us = -1_000_001),
            "display_offset_us -1000001",
        ),
        (with(|d| d.system_volume = 1.01), "system_volume 1.01"),
        (with(|d| d.system_volume = -0.01), "system_volume -0.01"),
        (with(|d| d.system_volume = f32::NAN), "system_volume NaN"),
        (with(|d| d.key_volume = 1.01), "key_volume 1.01"),
        (with(|d| d.key_volume = -0.01), "key_volume -0.01"),
        (with(|d| d.key_volume = f32::NAN), "key_volume NaN"),
        (
            with(|d| d.background_volume = 1.01),
            "background_volume 1.01",
        ),
        (
            with(|d| d.background_volume = -0.01),
            "background_volume -0.01",
        ),
        (
            with(|d| d.background_volume = f32::NAN),
            "background_volume NaN",
        ),
        (
            with(|d| d.queued_periods = 1),
            "queued_periods 1 is outside 2 to 3",
        ),
        (
            with(|d| d.queued_periods = 4),
            "queued_periods 4 is outside 2 to 3",
        ),
    ];
    for (d, says) in &refused {
        assert_invalid(d, &player, says);
    }
    // The master volume is gone: a version 3 file that sets it is refused
    // as an unknown key.
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    fs::write(root.device_settings(), "version = 3\nmaster_volume = 0.5\n").unwrap();
    assert!(matches!(
        load_settings::<DeviceSettings>(&root.device_settings()),
        Err(SettingsError::Parse(e)) if e.message().contains("master_volume")
    ));
    assert_invalid(
        &with(|d| d.scratch.adjust_counts_per_step = Some(0)),
        &player,
        "device.toml: [scratch] adjust_counts_per_step 0 is not positive",
    );
    assert!(
        load_written(
            &with(|d| d.scratch.adjust_counts_per_step = Some(1)),
            &player
        )
        .is_ok()
    );

    // The play options, located by table and key.
    let p = |f: fn(&mut PlayerSettings)| {
        let mut p = player.clone();
        f(&mut p);
        p
    };
    for ok in [
        p(|p| p.covers.sudden = 1_000),
        p(|p| p.covers.lift = 1_000),
        p(|p| p.covers.hidden = 1_000),
        p(|p| p.hispeed.green_target = 1),
        p(|p| p.hispeed.green_target = 6_000),
        p(|p| p.hispeed.classic_hispeed_x100 = 2_000),
        p(|p| p.hispeed.floating_step_x100 = 5),
    ] {
        assert!(load_written(&device, &ok).is_ok(), "{ok:?}");
    }
    let refused = [
        (
            p(|p| p.covers.sudden = 1_001),
            "player.toml: [covers] sudden 1001 is outside 0 to 1000",
        ),
        (
            p(|p| p.covers.hidden = 1_001),
            "player.toml: [covers] hidden 1001 is outside 0 to 1000",
        ),
        (
            p(|p| p.hispeed.green_target = 0),
            "player.toml: [hispeed] green_target 0 is outside 1 to 6000",
        ),
        (
            p(|p| p.hispeed.classic_hispeed_x100 = 2_001),
            "player.toml: [hispeed] classic_hispeed_x100 2001 is outside 1 to 2000",
        ),
        (
            p(|p| p.hispeed.floating_step_x100 = 7),
            "player.toml: [hispeed] floating_step_x100 7 is outside 5 to 100 in steps of 5",
        ),
    ];
    for (p, says) in &refused {
        assert_invalid(&device, p, says);
        assert!(p.options().is_err());
    }
    assert_eq!(
        p(|p| p.covers.sudden = 1_001).options(),
        Err(PlayerSettingsError::PlayOption {
            section: "covers",
            setting: "sudden",
            value: 1_001,
            expected: "0 to 1000",
        })
    );
}

/// The play options are integers in `player.toml`, and come back as they
/// were stored, through the file and through [`PlayerSettings::options`].
#[test]
fn play_options_round_trip_as_integers() {
    let (_dir, root) = temp_root();
    let mut s = Settings::load(&root).unwrap();
    assert_eq!(s.player.options().unwrap(), game::PlayOptions::default());
    let options = changed().player.options().unwrap();
    s.player.set_options(&options);
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    for line in [
        "[hispeed]",
        "mode = \"classic\"",
        "reference = \"max\"",
        "classic_hispeed_x100 = 235",
        "classic_step_x100 = 10",
        "floating_step_x100 = 25",
        "green_target = 280",
        "[covers]",
        "sudden = 120",
        "sudden_on = true",
        "lift = 80",
        "hidden = 40",
    ] {
        assert!(text.lines().any(|l| l == line), "{line} in {text}");
    }
    assert!(!text.contains('.'), "no floats: {text}");
    let back = Settings::load(&root).unwrap();
    assert_eq!(back.player.options().unwrap(), options);
    assert_eq!(back.player, s.player);
    // Every reference and both modes by their names.
    for (mode, reference) in [
        ("floating", "start"),
        ("classic", "main"),
        ("floating", "min"),
    ] {
        write_player(
            &root,
            format!("[hispeed]\nmode = \"{mode}\"\nreference = \"{reference}\"\n"),
        )
        .unwrap();
        let h = Settings::load(&root).unwrap().player.hispeed;
        let back = toml::to_string(&h).unwrap();
        assert!(back.contains(&format!("mode = \"{mode}\"")), "{back}");
        assert!(
            back.contains(&format!("reference = \"{reference}\"")),
            "{back}"
        );
    }
}

/// A float in `[hispeed]` or `[covers]` is refused as text of another
/// shape: the play options are integers.
#[test]
fn a_float_play_option_is_refused() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    for text in [
        "[hispeed]\ngreen_target = 300.0\n",
        "[hispeed]\nclassic_hispeed_x100 = 1.5\n",
        "[covers]\nsudden = 100.0\n",
    ] {
        write_player(&root, text).unwrap();
        assert!(
            matches!(Settings::load(&root), Err(SettingsError::Parse(_))),
            "{text}"
        );
    }
    write_player(&root, "[hispeed]\ngreen_target = 300\n").unwrap();
    assert_eq!(
        Settings::load(&root).unwrap().player.hispeed.green_target,
        300
    );
}

/// A `player.toml` setting `visible_time_ms` is refused before anything
/// else in it is read, with what sets hi-speed now; nothing is converted.
#[test]
fn a_player_toml_with_visible_time_ms_is_refused() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    for text in [
        "visible_time_ms = 600\n",
        // Before the typed parse: an unknown key or a bad value beside it
        // does not hide it.
        "visible_time_ms = 600\npreset = 3\n",
    ] {
        write_player(&root, text).unwrap();
        let e = Settings::load(&root).unwrap_err();
        assert_eq!(
            e,
            SettingsError::InvalidPlayer(PlayerSettingsError::VisibleTimeRemoved)
        );
        assert_eq!(
            Chain(&e).to_string(),
            "the settings cannot be used: player.toml: visible_time_ms is no longer read; \
             hi-speed is set by [hispeed] green_target (Floating) or classic_hispeed_x100 \
             (Classic); remove the line"
        );
        assert_eq!(
            fs::read_to_string(root.player_settings()).unwrap(),
            format!("version = 2\n{text}")
        );
    }
}

/// `speculation` in a `version = 3` file: absent, `true` and `false` each
/// read and write back as they were, an absent one staying absent; a value
/// that is not a boolean is refused naming the key.
#[test]
fn device_settings_keep_speculation_as_read() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    for (line, want) in [
        ("", None),
        (
            "speculation = true
",
            Some(true),
        ),
        (
            "speculation = false
",
            Some(false),
        ),
    ] {
        let text = format!(
            "version = 3
{line}"
        );
        fs::write(root.device_settings(), &text).unwrap();
        let s = Settings::load(&root).unwrap();
        assert_eq!(s.device.speculation, want);
        s.save(&root).unwrap();
        let written = fs::read_to_string(root.device_settings()).unwrap();
        let kept: Vec<&str> = written
            .lines()
            .filter(|l| l.starts_with("speculation"))
            .collect();
        assert_eq!(kept, line.lines().collect::<Vec<_>>(), "{written}");
        assert_eq!(Settings::load(&root).unwrap().device.speculation, want);
    }
}

#[test]
fn device_settings_refuse_a_speculation_that_is_not_a_boolean() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    fs::write(
        root.device_settings(),
        "version = 3
speculation = \"yes\"
",
    )
    .unwrap();
    let e = Settings::load(&root).unwrap_err();
    assert!(
        Chain(&e).to_string().contains("speculation"),
        "{}",
        Chain(&e)
    );
}

/// A `device.toml` without `version = 3`, none or another, is refused with
/// what to do; nothing is converted, and the file is left as it was. A
/// missing file gives the defaults, written with `version = 3`.
#[test]
fn a_device_toml_without_version_3_is_refused() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    let says = |found: &str| {
        format!(
            "device.toml has version {found}; this tapestry reads only version 3 \
             (the system, key and background volumes). Move device.toml aside; tapestry then \
             starts from defaults, and `tapestry keys` writes a new one."
        )
    };
    for (text, found, shown) in [
        ("[library]\nroots = []\n", None, "none"),
        ("version = 2\nmaster_volume = 0.5\n", Some(2), "2"),
        ("version = 4\n", Some(4), "4"),
    ] {
        fs::write(root.device_settings(), text).unwrap();
        let e = Settings::load(&root).unwrap_err();
        assert_eq!(e, SettingsError::DeviceVersion { found });
        assert_eq!(Chain(&e).to_string(), says(shown));
        assert_eq!(fs::read_to_string(root.device_settings()).unwrap(), text);
    }
    fs::write(root.device_settings(), "version = 3\n").unwrap();
    assert_eq!(
        Settings::load(&root).unwrap().device,
        DeviceSettings::default()
    );
    // Missing: the defaults, saved with their version.
    fs::remove_file(root.device_settings()).unwrap();
    let s = Settings::load(&root).unwrap();
    assert_eq!(s.device.version, game::DEVICE_SETTINGS_VERSION);
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.device_settings()).unwrap();
    assert!(text.lines().any(|l| l == "version = 3"), "{text}");
}

/// A `player.toml` without `version = 2`, none or another, is refused
/// before anything else in it is read, naming the displayed gauge's index
/// and what to do; nothing is converted, and the file is left as it was.
/// A missing file gives the defaults, NORMAL shown (index 2), written with
/// `version = 2`.
#[test]
fn a_player_toml_without_version_2_is_refused() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    let says = |found: &str| {
        format!(
            "player.toml has version {found}; this tapestry reads only version 2, where \
             displayed_gauge counts the built-in presets' gauges easiest first (ASSIST EASY 0, \
             EASY 1, NORMAL 2, HARD 3, EX HARD 4, HAZARD 5). Check displayed_gauge and add \
             `version = 2`, or move player.toml aside; tapestry then starts from defaults."
        )
    };
    for (text, found, shown) in [
        ("displayed_gauge = 0\n", None, "none"),
        ("preset = \"wide\"\n", None, "none"),
        // Before the other refusals and the typed parse.
        ("visible_time_ms = 600\npreset = 3\n", None, "none"),
        ("version = 1\ndisplayed_gauge = 3\n", Some(1), "1"),
        ("version = 3\n", Some(3), "3"),
    ] {
        fs::write(root.player_settings(), text).unwrap();
        let e = Settings::load(&root).unwrap_err();
        assert_eq!(e, SettingsError::PlayerVersion { found }, "{text}");
        assert_eq!(Chain(&e).to_string(), says(shown));
        assert_eq!(fs::read_to_string(root.player_settings()).unwrap(), text);
    }
    write_player(&root, "displayed_gauge = 3\n").unwrap();
    assert_eq!(Settings::load(&root).unwrap().player.displayed_gauge, 3);
    // Missing: the defaults, saved with their version.
    fs::remove_file(root.player_settings()).unwrap();
    let s = Settings::load(&root).unwrap();
    assert_eq!(s.player.version, game::PLAYER_SETTINGS_VERSION);
    assert_eq!(s.player.displayed_gauge, 2);
    assert_eq!(
        rules::beatoraja_style().gauges[s.player.displayed_gauge].id,
        "normal"
    );
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(text.starts_with("version = 2\n"), "{text}");
}

/// A `device.toml` whose adjustment roles collide with a lane, retry,
/// quit, each other or a reserved key, or whose scratch direction is not
/// the scratch's own key, is refused when it is loaded.
#[test]
fn a_colliding_device_toml_is_refused_at_load() {
    let player = PlayerSettings::default();
    for (d, says) in [
        (
            with(|d| d.keyboard.start = Some(lane_key(1))),
            "device.toml: keyboard key config: control 0x2c is bound to both key 1 and START",
        ),
        (
            with(|d| d.keyboard.select = Some(0x0e)),
            "device.toml: keyboard key config: control 0xe is bound to both retry and SELECT",
        ),
        (
            with(|d| d.keyboard.aux_positive = Some(0x12)),
            "bound to both START and the auxiliary positive key",
        ),
        (
            with(|d| d.keyboard.aux_negative = Some(0x3c)),
            "key 0x3c is reserved for hi-speed",
        ),
        (
            with(|d| d.keyboard.scratch_negative = Some(lane_key(2))),
            "the scratch's negative direction takes one of the scratch's own controls, not 0x1f",
        ),
        (
            with(|d| {
                d.controller.start = Some(4);
                d.controller_device = Some(ControllerDevice {
                    vendor_id: 1,
                    product_id: 2,
                    interface: None,
                });
                d.controller.lanes = vec![LaneKey {
                    control: 4,
                    lane: 3,
                }];
            }),
            "device.toml: controller key config: control 0x4 is bound to both key 3 and START",
        ),
        (
            with(|d| d.controller.select = Some(5)),
            "controller key config: it does not say which controller it belongs to",
        ),
    ] {
        assert_invalid(&d, &player, says);
    }
    // Moved together with the lane they share, the defaults load.
    let moved = with(|d| {
        set_lane(d, 0, 0x36);
        d.keyboard.scratch_positive = Some(0x36);
        d.keyboard.scratch_negative = Some(0x2a);
        d.keyboard.lanes.push(LaneKey {
            control: 0x2a,
            lane: 0,
        });
    });
    assert!(load_written(&moved, &player).is_ok());
}

#[test]
fn settings_keys_step_and_stop_at_their_bounds() {
    // F3 to F8, nothing either side; F1 and F2 (hi-speed, through the
    // play adjustments) and F12 are reserved too.
    let keys: Vec<u32> = Adjust::ALL.iter().map(|a| a.key()).collect();
    assert_eq!(keys, [0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42]);
    for a in Adjust::ALL {
        assert_eq!(Adjust::from_key(a.key()), Some(a));
        assert!(game::reserved_key(a.key()).is_some());
    }
    assert_eq!(game::SPEED_KEYS, [0x3b, 0x3c]);
    for key in game::SPEED_KEYS {
        assert_eq!(Adjust::from_key(key), None);
        assert_eq!(game::reserved_key(key), Some("hi-speed"));
    }
    assert_eq!(game::OVERLAY_KEY, 0x43);
    assert_eq!(
        game::reserved_key(game::OVERLAY_KEY),
        Some("the measurement overlay")
    );
    assert_eq!(Adjust::from_key(game::OVERLAY_KEY), None);
    for free in [0x3a, 0x44, 0x01, 0x0e] {
        assert_eq!(Adjust::from_key(free), None);
        assert_eq!(game::reserved_key(free), None);
    }
    assert!(game::reserved_key(game::KEEP_KEY).is_some());
    assert_eq!(game::NEXT_PRESET_KEY, game::KEEP_KEY);
    assert!(game::reserved_key(game::PREV_PRESET_KEY).is_some());

    let loaded = |percent| Volume {
        percent,
        intent: false,
    };
    let set = |percent| Volume {
        percent,
        intent: true,
    };
    let t = Tuning {
        system: loaded(45),
        key: loaded(100),
        background: loaded(40),
        display_offset_us: 2_000,
        input_offset_us: -3_000,
    };
    // Each key moves its own values only: the volume keys the key and
    // background volumes, each set only when its percent changes, never
    // the system volume.
    let steps = [
        (
            Adjust::VolumeDown,
            Tuning {
                key: set(95),
                background: set(35),
                ..t
            },
        ),
        (
            Adjust::VolumeUp,
            Tuning {
                background: set(45),
                ..t
            },
        ),
        (
            Adjust::DisplayOffsetDown,
            Tuning {
                display_offset_us: 1_000,
                ..t
            },
        ),
        (
            Adjust::DisplayOffsetUp,
            Tuning {
                display_offset_us: 3_000,
                ..t
            },
        ),
        (
            Adjust::InputOffsetDown,
            Tuning {
                input_offset_us: -4_000,
                ..t
            },
        ),
        (
            Adjust::InputOffsetUp,
            Tuning {
                input_offset_us: -2_000,
                ..t
            },
        ),
    ];
    for (a, after) in steps {
        assert_eq!(t.adjust(a), after, "{a:?}");
    }
    // A volume stops at 0 % and at unity; at its bound a key changes
    // nothing and sets no intent.
    let vol = |p| Tuning {
        key: loaded(p),
        background: loaded(p),
        ..t
    };
    assert_eq!(vol(0).adjust(Adjust::VolumeDown), vol(0));
    assert_eq!(vol(3).adjust(Adjust::VolumeDown).key, set(0));
    assert_eq!(vol(100).adjust(Adjust::VolumeUp), vol(100));
    assert_eq!(vol(98).adjust(Adjust::VolumeUp).background, set(100));
    assert_eq!(vol(0).volume(Channel::Key), 0.0);
    assert_eq!(vol(100).volume(Channel::Background), 1.0);
    assert_eq!(vol(0).volume(Channel::System), 0.45);
    // Offsets stop at ±1 s.
    let off = |us| Tuning {
        display_offset_us: us,
        input_offset_us: us,
        ..t
    };
    let top = off(999_500);
    assert_eq!(
        top.adjust(Adjust::DisplayOffsetUp).display_offset_us,
        1_000_000
    );
    assert_eq!(top.adjust(Adjust::InputOffsetUp).input_offset_us, 1_000_000);
    let bottom = off(-999_500);
    assert_eq!(
        bottom.adjust(Adjust::DisplayOffsetDown).display_offset_us,
        -1_000_000
    );
    assert_eq!(
        bottom.adjust(Adjust::InputOffsetDown).input_offset_us,
        -1_000_000
    );
}

/// A volume between whole percents is written back as it was until the
/// player sets it; then it is the set whole percent.
#[test]
fn an_untouched_volume_keeps_its_exact_value() {
    let mut s = changed();
    s.device.key_volume = 0.754;
    s.device.background_volume = 0.3;
    let t = Tuning::of(&s);
    assert_eq!((t.key.percent, t.background.percent), (75, 30));
    assert!(!t.key.intent && !t.background.intent && !t.system.intent);
    let mut kept = s.clone();
    t.adjust(Adjust::DisplayOffsetDown).apply_to(&mut kept);
    assert_eq!(kept.device.key_volume, 0.754);
    assert_eq!(kept.device.background_volume, 0.3);
    assert_eq!(kept.device.system_volume, 0.45);
    assert_eq!(kept.device.display_offset_us, 15_700);
    let mut moved = s.clone();
    t.adjust(Adjust::VolumeUp).apply_to(&mut moved);
    assert_eq!(moved.device.key_volume, 0.8);
    assert_eq!(moved.device.background_volume, 0.35);
    assert_eq!(moved.device.system_volume, 0.45);
}

/// The write intent decides what is written: a volume the player set
/// plays and is written at its whole percent, even at the percent it
/// loaded as; one only stepped back to where it was keeps the step's
/// percent; one a key could not move keeps its exact loaded value.
#[test]
fn a_set_volume_is_written_as_set() {
    let mut s = changed();
    s.device.key_volume = 0.754;
    // (a) Set to the percent it rounds to.
    let mut t = Tuning::of(&s);
    t.set_volume(Channel::Key, 75);
    assert!(t.key.intent);
    assert_eq!(t.volume(Channel::Key), 0.75);
    let mut written = s.clone();
    t.apply_to(&mut written);
    assert_eq!(written.device.key_volume, 0.75);
    // (b) Up and back down.
    let t = Tuning::of(&s)
        .adjust(Adjust::VolumeUp)
        .adjust(Adjust::VolumeDown);
    let mut written = s.clone();
    t.apply_to(&mut written);
    assert_eq!(written.device.key_volume, 0.75);
    // (c) Background 0.999 rounds to 100 %: F4 moves only the key volume,
    // and the background volume is written back exactly.
    let t = Tuning::of(&s).adjust(Adjust::VolumeUp);
    assert!(t.key.intent && !t.background.intent);
    let mut written = s.clone();
    t.apply_to(&mut written);
    assert_eq!(written.device.key_volume, 0.8);
    assert_eq!(written.device.background_volume, 0.999);
    // The setter clamps to unity.
    let mut t = Tuning::of(&s);
    t.set_volume(Channel::System, 250);
    assert_eq!(
        t.system,
        Volume {
            percent: 100,
            intent: true
        }
    );
}

/// Two names of one key (Raw Input names Print Screen 0x54 with Alt and
/// 0xE037 without, Pause 0xE11D and 0xE046 with Ctrl, Lang1 0x72 and
/// 0xE0F2) are one key: bound to two roles, lane and system, system and
/// system, or two lanes, they are refused.
#[test]
fn two_names_of_one_key_cannot_have_two_roles() {
    let player = PlayerSettings::default();
    let cases = [
        (
            with(|d| {
                set_lane(d, 4, 0x54);
                d.keyboard.quit = Some(0xE037);
            }),
            0xE037,
            Role::Lane(4),
            Role::Quit,
        ),
        (
            with(|d| {
                d.keyboard.retry = Some(0xE046);
                d.keyboard.quit = Some(0xE11D);
            }),
            0xE11D,
            Role::Retry,
            Role::Quit,
        ),
        (
            with(|d| {
                set_lane(d, 2, 0xE0F2);
                set_lane(d, 6, 0x72);
            }),
            0x72,
            Role::Lane(2),
            Role::Lane(6),
        ),
    ];
    for (d, control, first, second) in &cases {
        assert_eq!(
            d.keyboard.check(DeviceKind::Keyboard),
            Err(KeyError::Overlap {
                control: *control,
                first: *first,
                second: *second,
            })
        );
        assert_invalid(d, &player, "is bound to both");
    }
    // Each name alone is a key like any other; controllers have no names.
    assert!(load_written(&with(|d| d.keyboard.quit = Some(0x54)), &player).is_ok());
    let mut pad = with(|d| {
        d.controller_device = Some(ControllerDevice {
            vendor_id: 3,
            product_id: 4,
            interface: None,
        });
    });
    pad.controller.lanes = vec![
        LaneKey {
            control: 0x54,
            lane: 1,
        },
        LaneKey {
            control: 0xE037,
            lane: 2,
        },
    ];
    assert!(load_written(&pad, &player).is_ok());
    // The settings keys and the keep key have one name each.
    for code in game::Adjust::ALL
        .iter()
        .map(|a| a.key())
        .chain(game::SPEED_KEYS)
        .chain([game::KEEP_KEY, game::OVERLAY_KEY, game::PREV_PRESET_KEY])
    {
        for other in (0..=0xFF).chain(0xE000..=0xE1FF) {
            let same = input::raw::key_identity(eval::ControlId(other))
                == input::raw::key_identity(eval::ControlId(code));
            assert_eq!(same, other == code, "{other:#x} and {code:#x}");
        }
    }
}

/// `on_failure` in `player.toml`: `close` and `play-to-end` read as
/// themselves, a missing key gives `close`, an unknown value is a parse
/// error located at its line, and the value is written before the tables
/// and reads back.
#[test]
fn on_failure_reads_closes_by_default_and_round_trips() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    for (text, read) in [
        ("on_failure = \"close\"\n", FailureAction::Close),
        ("on_failure = \"play-to-end\"\n", FailureAction::PlayToEnd),
        ("on_failure = \"auto-shift\"\n", FailureAction::AutoShift),
        ("preset = \"wide\"\n", FailureAction::Close),
    ] {
        write_player(&root, text).unwrap();
        assert_eq!(
            Settings::load(&root).unwrap().player.on_failure,
            read,
            "{text}"
        );
    }
    write_player(&root, "preset = \"wide\"\non_failure = \"keep\"\n").unwrap();
    let e = Settings::load(&root).unwrap_err();
    let SettingsError::Parse(parse) = &e else {
        panic!("{e:?}");
    };
    let message = parse.to_string();
    assert!(message.contains("line 3"), "{message}");
    assert!(
        message.contains("close")
            && message.contains("play-to-end")
            && message.contains("auto-shift"),
        "{message}"
    );
    // Written first, ahead of the tables, and read back.
    fs::remove_file(root.player_settings()).unwrap();
    let mut s = Settings::load(&root).unwrap();
    s.player.on_failure = FailureAction::PlayToEnd;
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    let line = text
        .lines()
        .position(|l| l == "on_failure = \"play-to-end\"");
    let table = text.lines().position(|l| l.starts_with('['));
    assert!(line.is_some() && line < table, "{text}");
    assert_eq!(Settings::load(&root).unwrap().player, s.player);
}

/// `gauge_shift_floor` in `player.toml` (design.md "Session Policy Lives
/// Outside the Evaluator"): each floor reads as itself, a missing key gives
/// `normal`, any other value (`hard` included) refuses the file naming it,
/// and the value is written before the tables and reads back.
#[test]
fn gauge_shift_floor_reads_normal_by_default_and_round_trips() {
    use game::GaugeShiftFloor;
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    for (text, read) in [
        (
            "gauge_shift_floor = \"assist-easy\"\n",
            GaugeShiftFloor::AssistEasy,
        ),
        ("gauge_shift_floor = \"easy\"\n", GaugeShiftFloor::Easy),
        ("gauge_shift_floor = \"normal\"\n", GaugeShiftFloor::Normal),
        ("preset = \"wide\"\n", GaugeShiftFloor::Normal),
    ] {
        write_player(&root, text).unwrap();
        assert_eq!(
            Settings::load(&root).unwrap().player.gauge_shift_floor,
            read,
            "{text}"
        );
    }
    for bad in ["hard", "assist_easy", "ex-hard"] {
        write_player(
            &root,
            format!("preset = \"wide\"\ngauge_shift_floor = \"{bad}\"\n"),
        )
        .unwrap();
        let e = Settings::load(&root).unwrap_err();
        let SettingsError::Parse(parse) = &e else {
            panic!("{e:?}");
        };
        let message = parse.to_string();
        assert!(
            message.contains("line 3") && message.contains("gauge_shift_floor"),
            "{message}"
        );
        assert!(
            message.contains("assist-easy") && message.contains("normal"),
            "{message}"
        );
    }
    fs::remove_file(root.player_settings()).unwrap();
    let mut s = Settings::load(&root).unwrap();
    s.player.gauge_shift_floor = GaugeShiftFloor::AssistEasy;
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    let line = text
        .lines()
        .position(|l| l == "gauge_shift_floor = \"assist-easy\"");
    let table = text.lines().position(|l| l.starts_with('['));
    assert!(line.is_some() && line < table, "{text}");
    assert_eq!(Settings::load(&root).unwrap().player, s.player);
}

/// `lane_option` in `player.toml` (design.md "Lane Options", choosing it):
/// each option reads as itself, a missing key gives `off`, any other value
/// refuses the file naming it, and the value is written before the tables
/// and reads back.
#[test]
fn lane_option_reads_off_by_default_and_round_trips() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    for (text, read) in [
        ("lane_option = \"off\"\n", LaneOptionSetting::Off),
        ("lane_option = \"mirror\"\n", LaneOptionSetting::Mirror),
        ("lane_option = \"random\"\n", LaneOptionSetting::Random),
        ("lane_option = \"r-random\"\n", LaneOptionSetting::RRandom),
        ("lane_option = \"s-random\"\n", LaneOptionSetting::SRandom),
        ("preset = \"wide\"\n", LaneOptionSetting::Off),
    ] {
        write_player(&root, text).unwrap();
        assert_eq!(
            Settings::load(&root).unwrap().player.lane_option,
            read,
            "{text}"
        );
    }
    for bad in ["RANDOM", "h-random", "", "1"] {
        write_player(
            &root,
            format!("preset = \"wide\"\nlane_option = \"{bad}\"\n"),
        )
        .unwrap();
        let e = Settings::load(&root).unwrap_err();
        let SettingsError::Parse(parse) = &e else {
            panic!("{e:?}");
        };
        let message = parse.to_string();
        assert!(
            message.contains("line 3") && message.contains("lane_option"),
            "{message}"
        );
        assert!(message.contains("s-random"), "{message}");
    }
    fs::remove_file(root.player_settings()).unwrap();
    let mut s = Settings::load(&root).unwrap();
    s.player.lane_option = LaneOptionSetting::RRandom;
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    let line = text.lines().position(|l| l == "lane_option = \"r-random\"");
    let table = text.lines().position(|l| l.starts_with('['));
    assert!(line.is_some() && line < table, "{text}");
    assert_eq!(Settings::load(&root).unwrap().player, s.player);
}

#[test]
fn ln_mode_reads_ln_by_default_and_round_trips() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    for (text, read) in [
        ("ln_mode = \"ln\"\n", LnModeSetting::Ln),
        ("ln_mode = \"cn\"\n", LnModeSetting::Cn),
        ("ln_mode = \"hcn\"\n", LnModeSetting::Hcn),
        ("preset = \"wide\"\n", LnModeSetting::Ln),
    ] {
        write_player(&root, text).unwrap();
        let player = Settings::load(&root).unwrap().player;
        assert_eq!(player.ln_mode, read, "{text}");
    }
    for bad in ["CN", "lnmode", "", "1"] {
        write_player(&root, format!("preset = \"wide\"\nln_mode = \"{bad}\"\n")).unwrap();
        let e = Settings::load(&root).unwrap_err();
        let SettingsError::Parse(parse) = &e else {
            panic!("{e:?}");
        };
        let message = parse.to_string();
        assert!(
            message.contains("line 3") && message.contains("ln_mode"),
            "{message}"
        );
        assert!(message.contains("hcn"), "{message}");
    }
    fs::remove_file(root.player_settings()).unwrap();
    let mut s = Settings::load(&root).unwrap();
    s.player.ln_mode = LnModeSetting::Hcn;
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    let line = text.lines().position(|l| l == "ln_mode = \"hcn\"");
    let table = text.lines().position(|l| l.starts_with('['));
    assert!(line.is_some() && line < table, "{text}");
    assert_eq!(Settings::load(&root).unwrap().player, s.player);
}

#[test]
fn assist_options_read_off_by_default_round_trip_and_refuse_an_unknown_key() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    write_player(
        &root,
        "preset = \"wide\"
",
    )
    .unwrap();
    assert_eq!(
        Settings::load(&root).unwrap().player.assist,
        AssistSettings::default()
    );
    write_player(
        &root,
        "preset = \"wide\"
[assist]
constant = true
legacy_note = true
",
    )
    .unwrap();
    let read = Settings::load(&root).unwrap().player.assist;
    assert_eq!(
        read,
        AssistSettings {
            constant: true,
            legacy_note: true,
            ..AssistSettings::default()
        }
    );
    assert_eq!(AssistSettings::of(read.options()), read);
    write_player(
        &root,
        "preset = \"wide\"
[assist]
hidden_lanes = true
",
    )
    .unwrap();
    let e = Settings::load(&root).unwrap_err();
    let SettingsError::Parse(parse) = &e else {
        panic!("{e:?}");
    };
    assert!(parse.to_string().contains("hidden_lanes"), "{parse}");

    fs::remove_file(root.player_settings()).unwrap();
    let mut s = Settings::load(&root).unwrap();
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(!text.contains("[assist]"), "{text}");
    s.player.assist.mark_note = true;
    s.player.assist.bpm_guide = true;
    s.save(&root).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(
        text.contains(
            "[assist]
"
        ),
        "{text}"
    );
    assert_eq!(Settings::load(&root).unwrap().player, s.player);
}

/// A skin numbers the lane options in the panel's order, and each is found
/// again from the transform it records; another transform is none of them.
#[test]
fn lane_options_number_in_the_panel_order_and_come_back_from_their_transform() {
    for (n, s) in LaneOptionSetting::ALL.into_iter().enumerate() {
        assert_eq!(usize::from(s.index()), n, "{s:?}");
        assert_eq!(
            LaneOptionSetting::of(s.option().transform_id()),
            Some(s),
            "{s:?}"
        );
    }
    let later = chart_transform::TransformId {
        id: "random",
        version: 2,
    };
    assert_eq!(LaneOptionSetting::of(later), None);
}

/// The session's BGA answer (design.md "Differences from the source", BGA
/// setting): `on` shows the BGA, autoplay or not; `off` hides it, autoplay
/// or not; `autoplay` shows it only in an autoplay session. `expand` is
/// the setting's, whatever the mode.
#[test]
fn bga_session_shows_by_mode_and_autoplay() {
    for (mode, autoplay, shown) in [
        (BgaMode::On, false, true),
        (BgaMode::On, true, true),
        (BgaMode::Off, false, false),
        (BgaMode::Off, true, false),
        (BgaMode::Autoplay, false, false),
        (BgaMode::Autoplay, true, true),
    ] {
        for expand in [BgaExpand::Full, BgaExpand::KeepAspect, BgaExpand::Off] {
            let s = BgaSession {
                settings: BgaSettings { mode, expand },
                autoplay,
            };
            assert_eq!(s.shown(), shown, "{s:?}");
            assert_eq!(s.expand(), expand, "{s:?}");
        }
    }
}

/// `[bga]` in `player.toml` (design.md "Settings Files"): a file without it
/// reads `mode = "on"` and `expand = "keep-aspect"` and writes no `[bga]`
/// back; each value of each key reads as itself and is written back as
/// read; a value naming none, and an unknown key, refuse the file with an
/// error naming the key and the value.
#[test]
fn bga_mode_parses_and_refuses_unknown() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    write_player(&root, "preset = \"wide\"\n").unwrap();
    let read = Settings::load(&root).unwrap().player;
    assert_eq!(
        read.bga,
        BgaSettings {
            mode: BgaMode::On,
            expand: BgaExpand::KeepAspect,
        }
    );
    save_settings(&root.player_settings(), &read).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(!text.contains("[bga]"), "{text}");
    let modes = [
        ("on", BgaMode::On),
        ("autoplay", BgaMode::Autoplay),
        ("off", BgaMode::Off),
    ];
    let expands = [
        ("full", BgaExpand::Full),
        ("keep-aspect", BgaExpand::KeepAspect),
        ("off", BgaExpand::Off),
    ];
    for (m, mode) in modes {
        for (e, expand) in expands {
            let text = format!("preset = \"wide\"\n[bga]\nmode = \"{m}\"\nexpand = \"{e}\"\n");
            write_player(&root, &text).unwrap();
            let read = Settings::load(&root).unwrap().player;
            assert_eq!(read.bga, BgaSettings { mode, expand }, "{text}");
            save_settings(&root.player_settings(), &read).unwrap();
            assert_eq!(Settings::load(&root).unwrap().player, read, "{text}");
        }
    }
    for (text, key, value) in [
        ("[bga]\nmode = \"auto\"\n", "mode", "\"auto\""),
        ("[bga]\nmode = \"ON\"\n", "mode", "\"ON\""),
        (
            "[bga]\nexpand = \"keep_aspect\"\n",
            "expand",
            "\"keep_aspect\"",
        ),
        ("[bga]\nmode = 1\n", "mode", "1"),
        ("[bga]\nstretch = \"full\"\n", "stretch", "stretch"),
    ] {
        write_player(&root, text).unwrap();
        let e = Settings::load(&root).unwrap_err();
        assert!(matches!(e, SettingsError::Parse(_)), "{text}: {e:?}");
        let message = Chain(&e).to_string();
        assert!(
            message.contains(key) && message.contains(value),
            "{text}: {message}"
        );
    }
}

/// `language` in `player.toml`: a missing key gives `ja`, `ja` reads as
/// itself, a value naming no language refuses the file with an error
/// naming the key and the value, and a written file holds the language
/// ahead of the tables (design.md "Settings Files").
#[test]
fn language_reads_ja_by_default_refuses_others_and_is_written() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    for text in ["preset = \"wide\"\n", "language = \"ja\"\n"] {
        write_player(&root, text).unwrap();
        assert_eq!(
            Settings::load(&root).unwrap().player.language,
            Language::Ja,
            "{text}"
        );
    }
    write_player(&root, "preset = \"wide\"\nlanguage = \"xx\"\n").unwrap();
    let e = Settings::load(&root).unwrap_err();
    assert!(matches!(e, SettingsError::Parse(_)), "{e:?}");
    let message = Chain(&e).to_string();
    assert!(
        message.contains("language") && message.contains("xx"),
        "{message}"
    );
    fs::remove_file(root.player_settings()).unwrap();
    save_settings(&root.player_settings(), &PlayerSettings::default()).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    let line = text.lines().position(|l| l == "language = \"ja\"");
    let table = text.lines().position(|l| l.starts_with('['));
    assert!(line.is_some() && line < table, "{text}");
}

/// `target` in `player.toml`: a missing key reads `"max"`; each of the
/// twelve values reads as itself and is written back as read, ahead of the
/// tables; a value naming no target refuses the file with an error naming
/// the key and the value (design.md "Settings Files").
#[test]
fn target_reads_max_by_default_round_trips_and_refuses_others() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.player_settings().parent().unwrap()).unwrap();
    write_player(&root, "preset = \"wide\"\n").unwrap();
    assert_eq!(
        Settings::load(&root).unwrap().player.target,
        ScoreTarget::Max
    );
    let names = [
        "a-", "a", "a+", "aa-", "aa", "aa+", "aaa-", "aaa", "aaa+", "max-", "max", "next",
    ];
    for (target, name) in ScoreTarget::ALL.into_iter().zip(names) {
        write_player(&root, format!("preset = \"wide\"\ntarget = \"{name}\"\n")).unwrap();
        assert_eq!(
            Settings::load(&root).unwrap().player.target,
            target,
            "{name}"
        );
        let written = PlayerSettings {
            target,
            ..PlayerSettings::default()
        };
        save_settings(&root.player_settings(), &written).unwrap();
        let text = fs::read_to_string(root.player_settings()).unwrap();
        let line = text
            .lines()
            .position(|l| l == format!("target = \"{name}\""));
        let table = text.lines().position(|l| l.starts_with('['));
        assert!(line.is_some() && line < table, "{text}");
        assert_eq!(Settings::load(&root).unwrap().player, written, "{name}");
    }
    write_player(&root, "preset = \"wide\"\ntarget = \"s\"\n").unwrap();
    let e = Settings::load(&root).unwrap_err();
    assert!(matches!(e, SettingsError::Parse(_)), "{e:?}");
    let message = Chain(&e).to_string();
    assert!(
        message.contains("target") && message.contains("\"s\""),
        "{message}"
    );
}

/// The engine takes each of the three volumes from `device.toml`.
#[test]
fn device_settings_give_the_engine_each_volume() {
    let d = DeviceSettings {
        system_volume: 0.45,
        key_volume: 0.2,
        background_volume: 0.999,
        ..DeviceSettings::default()
    };
    let bank = std::sync::Arc::new(audio::SoundBank::from_sounds(48_000, Vec::new()));
    let mut e = audio::AudioEngine::new(bank, &[], 48_000, 480, 4, 0).unwrap();
    d.apply_to(&mut e);
    for c in Channel::ALL {
        assert_eq!(e.mixer().volume(c), d.volume(c), "{c:?}");
    }
}

/// `[controls] quit_hold_ms` in `player.toml` (design.md "Settings Files";
/// "Controller Play Loop"): a missing table gives 1000 and writes no
/// `[controls]` back; 200 and 10 000 read as themselves and are written
/// back as read; a value outside them, a value of another type and an
/// unknown key refuse the file with an error naming the key and the value.
#[test]
fn quit_hold_ms_is_read_validated_and_written() {
    let (_dir, root) = temp_root();
    fs::create_dir_all(root.path()).unwrap();
    write_player(&root, "preset = \"wide\"\n").unwrap();
    let read = Settings::load(&root).unwrap().player;
    assert_eq!(read.controls, ControlSettings { quit_hold_ms: 1000 });
    assert_eq!(read.controls.quit_hold_us(), 1_000_000);
    save_settings(&root.player_settings(), &read).unwrap();
    let text = fs::read_to_string(root.player_settings()).unwrap();
    assert!(!text.contains("[controls]"), "{text}");
    for ms in [200, 1000, 4321, 10_000] {
        let text = format!("preset = \"wide\"\n[controls]\nquit_hold_ms = {ms}\n");
        write_player(&root, &text).unwrap();
        let read = Settings::load(&root).unwrap().player;
        assert_eq!(read.controls.quit_hold_ms, ms, "{text}");
        save_settings(&root.player_settings(), &read).unwrap();
        assert_eq!(Settings::load(&root).unwrap().player, read, "{text}");
    }
    for ms in [199, 10_001, 0, -1000] {
        let text = format!("[controls]\nquit_hold_ms = {ms}\n");
        write_player(&root, &text).unwrap();
        let e = Settings::load(&root).unwrap_err();
        assert!(
            matches!(
                e,
                SettingsError::InvalidPlayer(PlayerSettingsError::QuitHold(v)) if v == ms
            ),
            "{text}: {e:?}"
        );
        let message = Chain(&e).to_string();
        assert!(
            message.contains("quit_hold_ms") && message.contains(&ms.to_string()),
            "{text}: {message}"
        );
    }
    for (text, value) in [
        ("[controls]\nquit_hold_ms = 1.5\n", "1.5"),
        ("[controls]\nquit_hold_ms = \"1000\"\n", "\"1000\""),
        ("[controls]\nhold_ms = 1000\n", "hold_ms"),
    ] {
        write_player(&root, text).unwrap();
        let e = Settings::load(&root).unwrap_err();
        assert!(matches!(e, SettingsError::Parse(_)), "{text}: {e:?}");
        let message = Chain(&e).to_string();
        assert!(message.contains(value), "{text}: {message}");
    }
}
