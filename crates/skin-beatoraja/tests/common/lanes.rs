#![allow(dead_code)]

pub const PARTS: &str = r#""image": [
    {"id": "nt", "src": "a", "x": 0, "y": 0, "w": 8, "h": 20},
    {"id": "ls", "src": "a", "x": 8, "y": 0, "w": 8, "h": 20},
    {"id": "le", "src": "a", "x": 16, "y": 0, "w": 8, "h": 20},
    {"id": "lb", "src": "a", "x": 24, "y": 0, "w": 8, "h": 20},
    {"id": "la", "src": "a", "x": 32, "y": 0, "w": 8, "h": 20},
    {"id": "mi", "src": "a", "x": 40, "y": 0, "w": 8, "h": 20},
    {"id": "bar", "src": "a", "x": 0, "y": 20, "w": 8, "h": 2},
    {"id": "cover", "src": "a", "x": 0, "y": 24, "w": 16, "h": 16},
    {"id": "lift", "src": "a", "x": 16, "y": 24, "w": 16, "h": 16},
    {"id": "deco", "src": "a", "x": 32, "y": 24, "w": 16, "h": 16},
    {"id": "g0", "src": "a", "x": 0, "y": 40, "w": 8, "h": 8},
    {"id": "g1", "src": "a", "x": 8, "y": 40, "w": 8, "h": 8},
    {"id": "g2", "src": "a", "x": 16, "y": 40, "w": 8, "h": 8},
    {"id": "g3", "src": "a", "x": 24, "y": 40, "w": 8, "h": 8}
    EXTRA]"#;

pub fn parts(extra: &str) -> String {
    let sep = if extra.is_empty() { "" } else { ", " };
    PARTS.replace("EXTRA", &format!("{sep}{extra}"))
}

pub fn lane_rects(y: i32, h: i32) -> String {
    let mut v: Vec<String> = (0..7)
        .map(|i| format!(r#"{{"x": {}, "y": {y}, "w": 50, "h": {h}}}"#, 100 + 50 * i))
        .collect();
    v.push(format!(r#"{{"x": 20, "y": {y}, "w": 80, "h": {h}}}"#));
    v.join(", ")
}

pub fn eight(name: &str) -> String {
    let v: Vec<String> = (0..8).map(|_| format!("\"{name}\"")).collect();
    format!("[{}]", v.join(", "))
}

pub fn indexed_ids(prefix: &str) -> String {
    let v: Vec<String> = (0..8).map(|i| format!("\"{prefix}{i}\"")).collect();
    format!("[{}]", v.join(", "))
}

pub fn note_with(dst: &str, extra: &str) -> String {
    let sep = if extra.is_empty() { "" } else { ", " };
    format!(
        r#""note": {{"id": "notes", "note": {n}, "lnstart": {s}, "lnend": {e},
            "lnbody": {b}, "lnactive": {a}, "hcnstart": {s}, "hcnend": {e},
            "hcnbody": {b}, "hcnactive": {a}, "hcndamage": {b}, "hcnreactive": {a},
            "mine": {m}, "dst": [{dst}]{sep}{extra}}}"#,
        n = eight("nt"),
        s = eight("ls"),
        e = eight("le"),
        b = eight("lb"),
        a = eight("la"),
        m = eight("mi"),
    )
}

pub fn note(extra: &str) -> String {
    note_with(&lane_rects(200, 600), extra)
}

pub const NOTES: &str = r#"{"id": "notes", "dst": [{"x": 0, "y": 0, "w": 0, "h": 0}]}"#;

pub fn cover(extra: &str) -> String {
    let sep = if extra.is_empty() { "" } else { ", " };
    format!(
        r#"{{"id": "cover", "offset": 4{sep}{extra},
            "dst": [{{"x": 20, "y": 800, "w": 430, "h": 600}}]}}"#
    )
}

pub fn lift_object(extra: &str) -> String {
    let sep = if extra.is_empty() { "" } else { ", " };
    format!(
        r#""liftCover": [{{"id": "liftc", "src": "a", "x": 16, "y": 24, "w": 16, "h": 16,
            "disapearLine": 200{sep}{extra}}}]"#
    )
}

pub fn lift(extra: &str) -> String {
    let sep = if extra.is_empty() { "" } else { ", " };
    format!(
        r#"{{"id": "liftc"{sep}{extra},
            "dst": [{{"x": 20, "y": 0, "w": 430, "h": 200}}]}}"#
    )
}

pub fn hidden_object(extra: &str) -> String {
    let sep = if extra.is_empty() { "" } else { ", " };
    format!(
        r#""hiddenCover": [{{"id": "hid", "src": "a", "x": 32, "y": 24, "w": 16, "h": 16,
            "disapearLine": 200{sep}{extra}}}]"#
    )
}

pub fn hidden(extra: &str) -> String {
    let sep = if extra.is_empty() { "" } else { ", " };
    format!(
        r#"{{"id": "hid"{sep}{extra},
            "dst": [{{"x": 20, "y": -400, "w": 430, "h": 600}}]}}"#
    )
}

pub fn body(extra: &str, objects: &str, dsts: &[&str]) -> String {
    let sep = if objects.is_empty() { "" } else { ", " };
    format!(
        r#"{}{sep}{objects}, "destination": [{}]"#,
        parts(extra),
        dsts.join(", ")
    )
}

pub fn with(objects: &str, dsts: &[&str]) -> super::Loaded {
    let objects = if objects.is_empty() {
        note("")
    } else {
        format!("{}, {objects}", note(""))
    };
    let mut all = vec![NOTES];
    all.extend_from_slice(dsts);
    super::import_body(&body("", &objects, &all))
}
