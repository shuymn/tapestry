//! The built-in presets, chosen by name (design.md "Standard Presets"). The
//! list lives here so every crate that chooses a preset by name shares it.

use crate::{RulePreset, beatoraja_style, lr2_style, tapestry};

/// The built-in presets' names, each also its preset ID, in the order they
/// are listed.
pub const BUILT_IN_PRESETS: [&str; 3] = ["tapestry", "beatoraja-style", "lr2-style"];

/// The built-in preset named `name`; `None` for any other name.
#[must_use]
pub fn built_in(name: &str) -> Option<RulePreset> {
    match name {
        "tapestry" => Some(tapestry()),
        "beatoraja-style" => Some(beatoraja_style()),
        "lr2-style" => Some(lr2_style()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{BUILT_IN_PRESETS, built_in};
    use crate::RulePreset;

    #[test]
    fn each_built_in_is_named_by_its_id() {
        for name in BUILT_IN_PRESETS {
            assert_eq!(built_in(name).map(|p| p.id), Some(name.to_owned()));
        }
        assert_eq!(built_in("custom"), None);
        assert_eq!(built_in("TAPESTRY"), None);
    }

    /// The (gauge id, lamp rank) pairs, easiest clear first.
    fn by_lamp(preset: &RulePreset) -> Vec<(&str, u16)> {
        let mut gauges: Vec<_> = preset.gauges.iter().collect();
        gauges.sort_by_key(|g| g.lamp);
        gauges.iter().map(|g| (g.id.as_str(), g.lamp)).collect()
    }

    #[test]
    fn built_in_lamp_ranks() {
        let style = [
            ("assist_easy", 0),
            ("easy", 1),
            ("normal", 2),
            ("hard", 3),
            ("ex_hard", 4),
            ("hazard", 5),
        ];
        assert_eq!(by_lamp(&crate::beatoraja_style()), style);
        assert_eq!(by_lamp(&crate::lr2_style()), style);
        assert_eq!(
            by_lamp(&crate::tapestry()),
            [("normal", 0), ("survival", 1)]
        );
        // Each lists its gauges easiest first, the order the displayed
        // gauge steps through, so the default index 2 is NORMAL in the
        // -style presets.
        for name in BUILT_IN_PRESETS {
            let preset = built_in(name).expect("a built-in");
            let listed: Vec<_> = preset
                .gauges
                .iter()
                .map(|g| (g.id.as_str(), g.lamp))
                .collect();
            assert_eq!(listed, by_lamp(&preset), "{name}");
            assert_eq!(preset.validate(), Ok(()));
        }
        assert_eq!(crate::beatoraja_style().gauges[2].id, "normal");
        assert_eq!(crate::lr2_style().gauges[2].id, "normal");
    }
}
