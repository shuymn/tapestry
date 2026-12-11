use super::{Analysis, R, did, stop, units};

#[cfg(test)]
macro_rules! overshoot {
    ($($check:tt)*) => {
        assert!($($check)*)
    };
}

#[cfg(not(test))]
macro_rules! overshoot {
    ($($check:tt)*) => {
        debug_assert!($($check)*)
    };
}

#[must_use]
#[derive(Debug)]
pub(crate) struct Paid {
    pub(in crate::lua::residual::paid) units: u64,
    pub(in crate::lua::residual::paid) site: &'static str,
}

pub(crate) fn charge(an: &Analysis, site: &'static str, n: u64) -> R<Paid> {
    #[cfg(test)]
    let before = {
        if n > 0 && crate::lua::tests::fail_at(site) {
            an.work.set(crate::lua::limits::MAX_ANALYSIS_WORK);
        }
        an.work.get()
    };
    let r = an.charge(n).map_err(stop);
    #[cfg(test)]
    crate::lua::tests::site_charged(site, an.work.get().saturating_sub(before));
    r.map(|()| Paid { units: n, site })
}

impl Paid {
    fn begin(&self) {
        if self.units > 0 {
            did(self.site);
        }
    }

    fn fits(&self, n: usize) {
        overshoot!(
            units(n) <= self.units,
            "{}: {n} units past a charge of {}",
            self.site,
            self.units
        );
    }

    pub(crate) fn start(self) {
        self.begin();
    }

    pub(crate) fn split(self, n: usize) -> (Self, Self) {
        self.fits(n);
        let first = units(n).min(self.units);
        (
            Self {
                units: first,
                site: self.site,
            },
            Self {
                units: self.units - first,
                site: self.site,
            },
        )
    }

    pub(crate) fn buffer<T>(self, n: usize) -> Buffer<T> {
        self.fits(n);
        self.begin();
        Buffer {
            items: Vec::with_capacity(n),
            n,
            site: self.site,
        }
    }

    pub(crate) fn copy<T: Clone>(self, from: &[T]) -> Vec<T> {
        self.fits(from.len());
        self.begin();
        from.to_vec()
    }

    pub(crate) fn owned(self, from: &str) -> String {
        self.fits(from.len());
        self.begin();
        from.to_owned()
    }

    pub(crate) fn join(self, a: &[u8], b: &[u8]) -> Box<[u8]> {
        let n = a.len().saturating_add(b.len());
        self.fits(n);
        self.begin();
        let mut joined = Vec::with_capacity(n);
        joined.extend_from_slice(a);
        joined.extend_from_slice(b);
        joined.into_boxed_slice()
    }

    pub(crate) fn text<E>(
        self,
        n: usize,
        write: impl FnOnce(&mut Text) -> Result<(), E>,
    ) -> Result<String, E> {
        self.fits(n);
        self.begin();
        let mut out = Text {
            out: String::with_capacity(n),
            n,
            site: self.site,
        };
        write(&mut out)?;
        Ok(out.out)
    }
}

#[derive(Debug)]
pub(crate) struct Buffer<T> {
    items: Vec<T>,
    n: usize,
    site: &'static str,
}

impl<T> Buffer<T> {
    pub(crate) fn push(&mut self, item: T) {
        let len = self.items.len().saturating_add(1);
        overshoot!(
            len <= self.n,
            "{}: held {len} items past its {}",
            self.site,
            self.n
        );
        self.items.push(item);
    }

    pub(crate) fn into_vec(self) -> Vec<T> {
        self.items
    }
}

#[derive(Debug)]
pub(crate) struct Text {
    out: String,
    n: usize,
    site: &'static str,
}

impl Text {
    pub(crate) fn push_str(&mut self, s: &str) {
        let len = self.out.len().saturating_add(s.len());
        overshoot!(
            len <= self.n,
            "{}: wrote {len} bytes past its {}",
            self.site,
            self.n
        );
        self.out.push_str(s);
    }

    pub(crate) fn push(&mut self, c: char) {
        self.push_str(c.encode_utf8(&mut [0; 4]));
    }
}

impl std::fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.push_str(s);
        Ok(())
    }
}
