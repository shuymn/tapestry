use skin_model::{RESULT, Scope, Ty, compile};

use super::*;

/// The class letters of the profile table (design §A; docs/stage3.md §3,
/// Result): N, D, one row per id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum C {
    N,
    D,
    /// A truthful constant (class D with its value).
    K(i32),
}

fn of<T>(c: Option<Class<T>>) -> Option<C> {
    c.map(|c| match c {
        Class::Bridge(_) => C::N,
        Class::Unavailable | Class::Omit => C::D,
    })
}

/// An image index's class: a bridge that is a whole number is a constant.
fn of_index(c: Option<Class<&'static str>>) -> Option<C> {
    match c {
        Some(Class::Bridge(e)) => Some(e.parse().map_or(C::N, C::K)),
        c => of(c),
    }
}

fn rows(spans: &[(i32, i32, C)]) -> Vec<(i32, C)> {
    spans
        .iter()
        .flat_map(|&(a, b, c)| (a..=b).map(move |id| (id, c)))
        .collect()
}

/// §A's numeric ids, the source's bundled skin's five more (S10-09i) and
/// the ids equal to or derived from bridged ones (S7-07c).
const NUMERIC: &[(i32, i32, C)] = &[
    (17, 19, C::N),
    (20, 29, C::N),
    (30, 37, C::N),
    (45, 49, C::N),
    (71, 72, C::N),
    (74, 76, C::N),
    (80, 89, C::N),
    (90, 91, C::N),
    (96, 96, C::N),
    (101, 103, C::N),
    (105, 108, C::N),
    (110, 116, C::N),
    (128, 128, C::N),
    (150, 158, C::N),
    (170, 172, C::N),
    (173, 173, C::N),
    (174, 174, C::N),
    (175, 175, C::N),
    (176, 178, C::N),
    (179, 180, C::D),
    (182, 182, C::D),
    (183, 184, C::N),
    (368, 368, C::N),
    (370, 377, C::N),
    (380, 399, C::D),
    (407, 407, C::N),
    (410, 427, C::N),
    (333, 333, C::N),
    (1163, 1164, C::N),
];

/// §A's texts: 5 N, 12 D.
const TEXT: &[(i32, i32, C)] = &[
    (3, 3, C::N),
    (10, 10, C::N),
    (12, 12, C::N),
    (14, 14, C::N),
    (16, 16, C::N),
    (120, 129, C::D),
    (1003, 1003, C::D),
    (1020, 1020, C::D),
];

/// §A's image indices: 10 N, 1 constant.
const IMAGE_INDEX: &[(i32, i32, C)] = &[
    (42, 42, C::N),
    (370, 371, C::N),
    (450, 456, C::N),
    (457, 457, C::K(0)),
];

/// §A's built-in options: 59 N (180 to 184 the chart's judgment class,
/// 190, 191, 194 and 195 its stage file and back image, 196 to 198 and
/// 1196 to 1204 the replay slots, 352 to 354 the EX score against the
/// play's target), then the 9 D constants with their values.
const OPTION_N: &[(i32, i32)] = &[
    (90, 91),
    (150, 155),
    (160, 164),
    (177, 177),
    (180, 184),
    (190, 191),
    (194, 195),
    (196, 198),
    (300, 307),
    (320, 327),
    (330, 330),
    (332, 332),
    (335, 335),
    (352, 354),
    (1100, 1101),
    (1196, 1204),
    (2244, 2245),
];
const OPTION_D: &[(i32, i32, bool)] = &[
    (50, 50, true),
    (51, 51, false),
    (280, 283, false),
    (289, 290, false),
    (1008, 1008, false),
];

/// C15: every id of §A gets its class, and no other id in a wide range has
/// one: the explicit tables are exactly §A's.
#[test]
fn every_profile_id_has_its_class() {
    for (name, table, f) in [
        (
            "numeric",
            NUMERIC,
            (|id| of(number(id))) as fn(i32) -> Option<C>,
        ),
        ("text", TEXT, |id| of(text(id))),
        ("image index", IMAGE_INDEX, |id| of_index(image_index(id))),
        ("event", &[(42, 42, C::D)], |id| of(event(id))),
    ] {
        let want = rows(table);
        for id in -10..=3_000 {
            let expected = want.iter().find(|&&(i, _)| i == id).map(|&(_, c)| c);
            assert_eq!(f(id), expected, "{name} {id}");
        }
    }
    let count = |c| {
        (-10..=3_000)
            .filter(|&id| of(number(id)) == Some(c))
            .count()
    };
    assert_eq!((count(C::N), count(C::D)), (110, 23));
    let n = OPTION_N.iter().flat_map(|&(a, b)| a..=b);
    let d = OPTION_D.iter().flat_map(|&(a, b, _)| a..=b);
    // 160 to 164 are N (constant per kind) with constant values.
    assert_eq!((n.clone().count(), d.clone().count()), (61, 9));
    for id in 0..=3_000 {
        let class = option(id);
        if n.clone().any(|i| i == id) {
            assert!(matches!(class, Some(Class::Bridge(_))), "option {id}");
        } else if let Some(&(.., v)) = OPTION_D.iter().find(|&&(a, b, _)| (a..=b).contains(&id)) {
            assert_eq!(
                class,
                Some(Class::Bridge(ResOption::Constant(v))),
                "option {id}"
            );
        } else {
            assert_eq!(class, None, "option {id}");
        }
    }
    // Each is a built-in the source's factory knows, so a numeric op
    // reaches the profile before the declared items.
    for id in n.clone().chain(d.clone()) {
        assert!(crate::import::ops::is_builtin(id), "option {id}");
    }
    assert_eq!(option(160), Some(Class::Bridge(ResOption::Constant(true))));
    // The judgment class reads the chart's field as play's does, 180 under
    // its validity; no group guard, since the class is the chart's under
    // every status.
    for (id, src) in [
        (180, "chart.judge_class_valid && chart.judge_class == 0"),
        (181, "chart.judge_class == 1"),
        (182, "chart.judge_class == 2"),
        (183, "chart.judge_class == 3"),
        (184, "chart.judge_class == 4"),
    ] {
        assert_eq!(
            option(id),
            Some(Class::Bridge(ResOption::Expr(src))),
            "{id}"
        );
        assert_eq!(option_guard(id), "true", "{id}");
    }
    assert_eq!(timer(2), Timer::Builtin(result_timer::FADEOUT));
    for id in [0, 173, 174] {
        assert_eq!(timer(id), Timer::Unset, "{id}");
    }
    let supported = (0..3_000)
        .filter(|&id| !matches!(timer(id), Timer::Unsupported))
        .count();
    assert_eq!(supported, 4);
    // The essential parts: the EX score's numbers and the clear type.
    let part = |id| match number(id) {
        Some(Class::Bridge(v)) => v.part,
        _ => None,
    };
    for id in 0..=3_000 {
        let want = match id {
            71 | 101 | 171 => Some(EssentialPart::ResultScore),
            370 => Some(EssentialPart::ResultStatus),
            _ => None,
        };
        assert_eq!(part(id), want, "{id}");
    }
    assert!(status_index(370) && !status_index(371));
}

/// Every bridge compiles against the result schema with its type, its
/// validity a boolean, and its declared range is its expression's.
#[test]
fn every_bridge_compiles_against_the_result_schema() {
    let scope = Scope::new(&RESULT);
    for id in 0..=2_000 {
        if let Some(Class::Bridge(v)) = number(id) {
            compile(v.expr, &scope, Ty::Int).unwrap_or_else(|e| panic!("{id}: {e}"));
            compile(v.guard, &scope, Ty::Bool).unwrap();
            assert!(v.range.0 <= v.range.1, "{id}");
            assert!(v.range.0 >= i64::from(i32::MIN), "{id}");
            assert!(v.range.1 <= i64::from(i32::MAX), "{id}");
        }
        if let Some(Class::Bridge(ResOption::Expr(e))) = option(id) {
            compile(e, &scope, Ty::Bool).unwrap();
            compile(&format!("!({e})"), &scope, Ty::Bool).unwrap();
        }
        if let Some(Class::Bridge(e)) = image_index(id) {
            compile(e, &scope, Ty::Int).unwrap();
        }
    }
}

#[test]
fn the_assist_lamps_read_the_results_own_clear_type_apart() {
    use skin_model::{LampKey, result_field as f};
    for key in LampKey::ALL {
        let mut a = [0; f::COUNT];
        a[usize::from(f::RESULT_VALID)] = 1;
        a[usize::from(f::RESULT_CLEAR)] = key.clear_type();
        let fields = ResultFields(a);
        let index = ResValue {
            expr: CLEAR_TYPE,
            guard: "true",
            range: (-1, 10),
            part: None,
        };
        assert_eq!(read_number(&index, &fields), Read::Value(key.clear_type()));
        let lit = |b: bool| Read::Value(i32::from(b));
        assert_eq!(
            read_option(1100, &fields),
            lit(key == LampKey::Assist),
            "{key:?}"
        );
        assert_eq!(
            read_option(1101, &fields),
            lit(key == LampKey::AssistEasy),
            "{key:?}"
        );
    }
    assert_eq!(
        (
            LampKey::Assist.clear_type(),
            LampKey::AssistEasy.clear_type()
        ),
        (2, 3)
    );
    let mut a = [0; f::COUNT];
    a[usize::from(f::RESULT_CLEAR)] = 2;
    assert_eq!(read_option(1100, &ResultFields(a)), Read::Unavailable);
}

/// The mean's whole ms and hundredths truncate toward 0 with the mean's
/// sign, as the source's (`IntegerPropertyFactory.java:422-433`): −1.49
/// ms is −1 and −49, where floor division would give −2 and 51.
#[test]
fn the_mean_truncates_toward_zero() {
    let mut f = [0; skin_model::result_field::COUNT];
    f[usize::from(skin_model::result_field::RESULT_VALID)] = 1;
    f[usize::from(skin_model::result_field::TIMING_VALID)] = 1;
    let at = |mean: i32| {
        let mut f = f;
        f[usize::from(skin_model::result_field::TIMING_MEAN_X100)] = mean;
        let fields = ResultFields(f);
        let get = |id| match number(id) {
            Some(Class::Bridge(v)) => read_number(&v, &fields),
            _ => Read::Unavailable,
        };
        (get(374), get(375))
    };
    assert_eq!(at(-149), (Read::Value(-1), Read::Value(-49)));
    assert_eq!(at(149), (Read::Value(1), Read::Value(49)));
    assert_eq!(at(-5), (Read::Value(0), Read::Value(-5)));
    assert_eq!(at(-14_900), (Read::Value(-149), Read::Value(0)));
    // No samples: unavailable.
    let none = ResultFields([0; skin_model::result_field::COUNT]);
    let Some(Class::Bridge(v)) = number(374) else {
        panic!()
    };
    assert_eq!(read_number(&v, &none), Read::Unavailable);
}

/// 173 is the best max combo before this play and 175 this play's less
/// it, each drawn only with a known best and hidden as `i32::MIN` while
/// the comparison hides it (no play counts for the best).
#[test]
fn best_max_combo_reads_173_and_175() {
    use skin_model::result_field as f;
    let mut a = [0; f::COUNT];
    a[usize::from(f::RESULT_VALID)] = 1;
    a[usize::from(f::BEST_KNOWN)] = 1;
    a[usize::from(f::BEST_MAX_COMBO)] = 100;
    a[usize::from(f::BEST_MAX_COMBO_DIFF)] = 20;
    let get = |a: &[i32; f::COUNT], id| match number(id) {
        Some(Class::Bridge(v)) => read_number(&v, &ResultFields(*a)),
        _ => Read::Unavailable,
    };
    assert_eq!(
        (get(&a, 173), get(&a, 175)),
        (Read::Value(100), Read::Value(20))
    );
    a[usize::from(f::BEST_MAX_COMBO_DIFF)] = -20;
    assert_eq!(get(&a, 175), Read::Value(-20));
    a[usize::from(f::BEST_MAX_COMBO)] = i32::MIN;
    a[usize::from(f::BEST_MAX_COMBO_DIFF)] = i32::MIN;
    assert_eq!(
        (get(&a, 173), get(&a, 175)),
        (Read::Value(i32::MIN), Read::Value(i32::MIN))
    );
    a[usize::from(f::BEST_KNOWN)] = 0;
    assert_eq!(
        (get(&a, 173), get(&a, 175)),
        (Read::Unavailable, Read::Unavailable)
    );
}

/// The player's totals read as their fields in every view and status,
/// without the result's validity: at 2 147 483 647 s, 17 reads 596 523, 18
/// the minutes 14 and 19 the seconds 7; 30 to 37 and 333 the plays, clears,
/// fails, PERFECT to POOR and PERFECT to BAD.
#[test]
fn the_player_totals_read_as_the_fields() {
    use skin_model::result_field as f;
    let mut a = [0; f::COUNT];
    let values = [596_523, 14, 7, 7, 3, 4, 101, 202, 303, 404, 505, 1_010];
    for (slot, v) in (f::PLAYER_TIME_H..).zip(values) {
        a[usize::from(slot)] = v;
    }
    assert_eq!(a[usize::from(f::RESULT_VALID)], 0);
    let get = |id| match number(id) {
        Some(Class::Bridge(v)) => read_number(&v, &ResultFields(a)),
        _ => Read::Unavailable,
    };
    for (id, want) in [
        (17, 596_523),
        (18, 14),
        (19, 7),
        (30, 7),
        (31, 3),
        (32, 4),
        (33, 101),
        (34, 202),
        (35, 303),
        (36, 404),
        (37, 505),
        (333, 1_010),
    ] {
        assert_eq!(get(id), Read::Value(want), "{id}");
    }
}

/// 72 is twice the notes; 85 to 89 each grade's whole percent of the
/// notes, hidden with no notes; 376 and 377 the standard deviation's whole
/// ms and hundredths (`IntegerPropertyFactory.java:127-129`, `:434-440`,
/// `:503-509`).
#[test]
fn derived_result_numbers_read_as_the_source() {
    use skin_model::result_field as f;
    let mut a = [0; f::COUNT];
    for (field, v) in [
        (f::RESULT_VALID, 1),
        (f::CHART_NOTES_VALID, 1),
        (f::CHART_NOTES, 900),
        (f::COUNT_PERFECT, 600),
        (f::COUNT_GREAT, 299),
        (f::COUNT_POOR, 1),
        (f::TIMING_VALID, 1),
        (f::TIMING_SD_X100, 1_234),
    ] {
        a[usize::from(field)] = v;
    }
    let get = |f: &[i32; f::COUNT], id| match number(id) {
        Some(Class::Bridge(v)) => read_number(&v, &ResultFields(*f)),
        _ => Read::Unavailable,
    };
    for (id, want) in [
        (72, 1_800),
        (85, 66),
        (86, 33),
        (87, 0),
        (89, 0),
        (376, 12),
        (377, 34),
    ] {
        assert_eq!(get(&a, id), Read::Value(want), "{id}");
    }
    a[usize::from(f::CHART_NOTES)] = 0;
    for id in 85..=89 {
        assert_eq!(get(&a, id), Read::Unavailable, "{id}");
    }
    a[usize::from(f::RESULT_VALID)] = 0;
    assert_eq!(get(&a, 72), Read::Unavailable);
}
