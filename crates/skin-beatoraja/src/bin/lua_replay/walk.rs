//! `--walk`: one skin replayed in each configuration `lua_report --walk`
//! walks, each result under its configuration index.

use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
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

/// What a configuration's replay that panicked stopped with.
const PANIC: &str = "panic";

/// Each configuration of the skin at `entry` under `root`, by index: the
/// default, then each catalogue row toggled alone, `each` called on each
/// as it ends. A header that is not read is configuration 0, not
/// compared; a panicking configuration is not compared and the walk goes
/// on.
pub fn walk(
    root: &Path,
    entry: &str,
    o: &Options,
    each: &mut dyn FnMut(usize, &Configured),
) -> Vec<Configured> {
    let mut out = Vec::new();
    let mut push = |c: Configured| {
        each(out.len(), &c);
        out.push(c);
    };
    let h = match catch_unwind(AssertUnwindSafe(|| header(root, entry))) {
        Ok(Ok(h)) => h,
        Ok(Err(s)) => {
            push(Configured::Stopped(s));
            return out;
        }
        Err(_) => {
            push(Configured::Stopped(Stop::Failed(PANIC.into())));
            return out;
        }
    };
    let rows = catalogue::rows(h.header());
    for (k, row) in std::iter::once(None)
        .chain(rows.iter().map(Some::<&Row>))
        .enumerate()
    {
        let choice = match row {
            None => Some(Default::default()),
            Some(r) => catalogue::choice(h.header(), r),
        };
        let Some(c) = choice else {
            push(Configured::Unselectable);
            continue;
        };
        let replayed = catch_unwind(AssertUnwindSafe(|| {
            #[cfg(test)]
            if o.panic_at == Some(k) {
                panic!("configuration {k}");
            }
            #[cfg(not(test))]
            let _ = k;
            replay_named(root, &h, &c.options, &c.files, o)
        }));
        push(match replayed {
            Ok(Ok(r)) => Configured::Replayed(Box::new(r)),
            Ok(Err(s)) => Configured::Stopped(s),
            Err(_) => Configured::Stopped(Stop::Failed(PANIC.into())),
        });
    }
    out
}

/// Configuration `k` of skin `index` as text; error texts only under
/// `--local`.
pub fn block(index: usize, k: usize, c: &Configured, o: &Options) -> String {
    let title = format!("skin {index} configuration {k}");
    match c {
        Configured::Replayed(r) => r.titled(&title, o.local, o.all),
        Configured::Unselectable => format!("{title}\nunselectable\n"),
        Configured::Stopped(Stop::Failed(e)) => {
            format!("{title}\nfailed: {}\n", if o.local { e } else { "-" })
        }
        Configured::Stopped(Stop::Differs) => {
            format!("{title}\nthe reference import differs from production's\n")
        }
    }
}

/// Skin `index`'s summary line, and its exit status: 2 when a
/// configuration was unselectable or not compared, whether or not another
/// disagrees, else 1 when one disagrees, else 0.
pub fn summary(index: usize, configurations: &[Configured]) -> (String, i32) {
    let (mut agree, mut disagree, mut unselectable, mut stopped) =
        (0, Vec::new(), Vec::new(), Vec::new());
    for (k, c) in configurations.iter().enumerate() {
        match c {
            Configured::Replayed(r) if r.passes() => agree += 1,
            Configured::Replayed(_) => disagree.push(k),
            Configured::Unselectable => unselectable.push(k),
            Configured::Stopped(_) => stopped.push(k),
        }
    }
    let mut out = String::new();
    let _ = writeln!(
        out,
        "skin {index}: configurations {}, agree {agree}, disagree {disagree:?}, \
         unselectable {unselectable:?}, not compared {stopped:?}",
        configurations.len()
    );
    let status = if !(stopped.is_empty() && unselectable.is_empty()) {
        2
    } else {
        i32::from(!disagree.is_empty())
    };
    (out, status)
}

/// Every block of skin `index`'s walk, then its summary, and the exit
/// status [`summary`] gives.
#[cfg(test)]
pub fn text(index: usize, configurations: &[Configured], o: &Options) -> (String, i32) {
    let mut out: String = configurations
        .iter()
        .enumerate()
        .map(|(k, c)| block(index, k, c, o))
        .collect();
    let (line, status) = summary(index, configurations);
    out.push_str(&line);
    (out, status)
}
