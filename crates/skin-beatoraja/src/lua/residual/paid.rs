use super::{Analysis, R, did, stop, units};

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
        debug_assert!(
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

    pub(crate) fn buffer<T>(self, n: usize) -> Vec<T> {
        self.fits(n);
        self.begin();
        Vec::with_capacity(n)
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
        write: impl FnOnce(&mut String) -> Result<(), E>,
    ) -> Result<String, E> {
        self.fits(n);
        self.begin();
        let mut out = String::with_capacity(n);
        write(&mut out)?;
        debug_assert!(
            out.len() <= n,
            "{}: wrote {} bytes past its {n}",
            self.site,
            out.len()
        );
        Ok(out)
    }
}
