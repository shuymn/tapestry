//! `--walk`: one skin replayed in each configuration `lua_report --walk`
//! walks, each result under its configuration index.

use std::fmt::Write as _;
use std::path::Path;

use crate::catalogue::{self, Row};
use crate::report::Report;
use crate::{Options, Stop, header, replay_named};

/// One configuration's replay.
#[derive(Debug)]
pub enum Configured {
    Replayed(Box<Report>),
    /// The row's names select another row ([`catalogue::choice`]).
    Unselectable,
    Stopped(Stop),
}

/// Each configuration of the skin at `entry` under `root`, by index: the
/// default, then each catalogue row toggled alone; `Err` when the header
/// is not read.
///
/// # Errors
///
/// [`Stop`].
pub fn walk(root: &Path, entry: &str, o: &Options) -> Result<Vec<Configured>, Stop> {
    let h = header(root, entry)?;
    let rows = catalogue::rows(h.header());
    Ok(std::iter::once(None)
        .chain(rows.iter().map(Some))
        .map(|row: Option<&Row>| {
            let choice = match row {
                None => Some(Default::default()),
                Some(r) => catalogue::choice(h.header(), r),
            };
            let Some(c) = choice else {
                return Configured::Unselectable;
            };
            match replay_named(root, &h, &c.options, &c.files, o) {
                Ok(r) => Configured::Replayed(Box::new(r)),
                Err(s) => Configured::Stopped(s),
            }
        })
        .collect())
}

/// Skin `index`'s walk as text, and its exit status: 1 when a
/// configuration disagrees, 2 when one did not compare or the header was
/// not read. Error texts only under `--local`.
pub fn text(index: usize, walked: &Result<Vec<Configured>, Stop>, o: &Options) -> (String, i32) {
    let mut out = String::new();
    let why = |e: &str| if o.local { e.to_owned() } else { "-".into() };
    let configurations = match walked {
        Ok(c) => c,
        Err(Stop::Failed(e)) => {
            let _ = writeln!(out, "skin {index}\nfailed: {}", why(e));
            return (out, 2);
        }
        Err(Stop::Differs) => {
            let _ = writeln!(
                out,
                "skin {index}\nthe reference import differs from production's"
            );
            return (out, 2);
        }
    };
    let (mut agree, mut disagree, mut unselectable, mut stopped) =
        (0, Vec::new(), Vec::new(), Vec::new());
    for (k, c) in configurations.iter().enumerate() {
        let title = format!("skin {index} configuration {k}");
        match c {
            Configured::Replayed(r) => {
                out.push_str(&r.titled(&title, o.local, o.all));
                if r.passes() {
                    agree += 1;
                } else {
                    disagree.push(k);
                }
            }
            Configured::Unselectable => {
                let _ = writeln!(out, "{title}\nunselectable");
                unselectable.push(k);
            }
            Configured::Stopped(Stop::Failed(e)) => {
                let _ = writeln!(out, "{title}\nfailed: {}", why(e));
                stopped.push(k);
            }
            Configured::Stopped(Stop::Differs) => {
                let _ = writeln!(
                    out,
                    "{title}\nthe reference import differs from production's"
                );
                stopped.push(k);
            }
        }
    }
    let _ = writeln!(
        out,
        "skin {index}: configurations {}, agree {agree}, disagree {disagree:?}, \
         unselectable {unselectable:?}, not compared {stopped:?}",
        configurations.len()
    );
    let status = if !stopped.is_empty() {
        2
    } else {
        i32::from(!disagree.is_empty())
    };
    (out, status)
}
