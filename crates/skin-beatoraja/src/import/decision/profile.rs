use skin_model::decision_timer;

use super::super::result::profile::ResOption;
use super::super::selection::profile::Class;
use super::super::timer::Timer;

/// The decision text `id`: the chart's labels, as on play
/// ([`super::super::property::str_by_id`] reads them, 12 and 16 the full
/// strings); the difficulty table's line omitted, the source's empty
/// string without difficulty tables
/// (`skin/property/StringPropertyFactory.java:261`).
pub(crate) fn text(id: i32) -> Option<Class<()>> {
    Some(match id {
        10..=16 => Class::Bridge(()),
        1003 => Class::Omit,
        _ => return None,
    })
}

pub(crate) fn option(id: i32) -> Option<Class<ResOption>> {
    use ResOption::{Constant, JudgeClass};
    Some(Class::Bridge(match id {
        32 | 33 => Constant(false),
        50 => Constant(true),
        51 => Constant(false),
        160 => Constant(true),
        161..=164 => Constant(false),
        180..=184 => JudgeClass,
        280..=283 | 289 | 290 | 1008 => Constant(false),
        _ => return None,
    }))
}

pub(crate) fn timer(id: i32) -> Timer {
    match id {
        1 => Timer::Builtin(decision_timer::INPUT),
        2 => Timer::Builtin(decision_timer::FADEOUT),
        0 => Timer::Unset,
        _ => Timer::Unsupported,
    }
}

#[cfg(test)]
mod tests;
