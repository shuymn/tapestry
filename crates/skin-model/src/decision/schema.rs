#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use crate::schema::{Export, Schema, TimerDef};

const fn timer(name: &'static str) -> TimerDef {
    TimerDef {
        name,
        export: Export::TapestryOnly,
    }
}

pub static DECISION: Schema = Schema {
    fields: &[],
    timers: &[timer("screen"), timer("fadeout"), timer("input")],
    enums: &[],
};

crate::slot::slots! {
    pub mod timer(super::DECISION.timers) {
        SCREEN = "screen",
        FADEOUT = "fadeout",
        INPUT = "input",
    }
}

#[cfg(test)]
mod tests {
    use super::{DECISION, timer};

    #[test]
    fn the_timers_are_at_their_slots() {
        DECISION.check().unwrap();
        let names: Vec<&str> = DECISION.timers.iter().map(|t| t.name).collect();
        assert_eq!(names, ["screen", "fadeout", "input"]);
        assert_eq!(usize::from(timer::BUILTIN), names.len());
        assert!(DECISION.fields.is_empty());
    }
}
