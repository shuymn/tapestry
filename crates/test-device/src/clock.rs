pub const RATE_PPM: i128 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ping {
    pub sent: i64,
    pub device: u64,
    pub received: i64,
}

impl Ping {
    #[must_use]
    pub fn from_ticks(sent: i64, device: u64, received: i64, freq: i64) -> Self {
        let us = |t: i64| i128::from(t) * 1_000_000;
        let f = i128::from(freq.max(1));
        let to_i64 = |v: i128| i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX });
        Self {
            sent: to_i64(us(sent).div_euclid(f)),
            device,
            received: to_i64(-((-us(received)).div_euclid(f))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    NoPings,
    Order { index: usize },
    Inconsistent { culprits: Vec<usize> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Line {
    alpha: i128,
    beta: i128,
    gamma: i128,
}

#[derive(Clone, Copy, Debug)]
struct Vertex {
    num_a: i128,
    num_b: i128,
    den: i128,
}

fn meet(l: Line, m: Line) -> Option<Vertex> {
    let det = l.alpha * m.beta - m.alpha * l.beta;
    if det == 0 {
        return None;
    }
    let s = det.signum();
    Some(Vertex {
        num_a: s * (l.gamma * m.beta - m.gamma * l.beta),
        num_b: s * (l.alpha * m.gamma - m.alpha * l.gamma),
        den: det.abs(),
    })
}

#[derive(Clone, Copy, Debug)]
struct Half {
    line: Line,
    ge: bool,
}

impl Half {
    fn holds(self, v: Vertex) -> bool {
        let l = self.line;
        let lhs = l.alpha * v.num_a + l.beta * v.num_b - l.gamma * v.den;
        if self.ge { lhs >= 0 } else { lhs <= 0 }
    }
}

#[derive(Clone, Debug)]
struct Polygon {
    edges: Vec<Line>,
}

impl Polygon {
    fn vertices(&self) -> Option<Vec<Vertex>> {
        let n = self.edges.len();
        (0..n)
            .map(|k| meet(*self.edges.get(k)?, *self.edges.get((k + 1) % n)?))
            .collect()
    }

    fn clip(self, h: Half) -> Option<Self> {
        let vertices = self.vertices()?;
        let inside: Vec<bool> = vertices.iter().map(|&v| h.holds(v)).collect();
        if inside.iter().all(|&i| i) {
            return Some(self);
        }
        if !inside.iter().any(|&i| i) {
            return None;
        }
        let n = self.edges.len();
        let mut edges = Vec::with_capacity(n + 1);
        for k in 0..n {
            let start = *inside.get((k + n - 1) % n)?;
            let end = *inside.get(k)?;
            if start || end {
                edges.push(*self.edges.get(k)?);
            }
            if start && !end {
                edges.push(h.line);
            }
        }
        Some(Self { edges })
    }
}

#[derive(Clone, Debug)]
pub struct Bounds {
    vertices: Vec<Vertex>,
    sent0: i64,
    device0: u64,
}

fn constraints(pings: &[Ping], skip: Option<usize>) -> Result<Option<Bounds>, Error> {
    let mut kept = pings.iter().enumerate().filter(|&(i, _)| Some(i) != skip);
    let Some((_, first)) = kept.next() else {
        return Err(Error::NoPings);
    };
    let (sent0, device0) = (first.sent, first.device);
    let rel = |p: &Ping| {
        (
            i128::from(p.sent) - i128::from(sent0),
            i128::from(p.device) - i128::from(device0),
            i128::from(p.received) - i128::from(sent0),
        )
    };
    let (_, _, r0) = rel(first);
    let scale = 1_000_000;
    let b_line = |ppm: i128| Line {
        alpha: 0,
        beta: scale,
        gamma: scale + ppm,
    };
    let mut poly = Some(Polygon {
        edges: vec![
            b_line(-RATE_PPM),
            Line {
                alpha: 1,
                beta: 0,
                gamma: r0,
            },
            b_line(RATE_PPM),
            Line {
                alpha: 1,
                beta: 0,
                gamma: 0,
            },
        ],
    });
    for (_, p) in kept {
        let (s, d, r) = rel(p);
        let line = |gamma| Line {
            alpha: 1,
            beta: d,
            gamma,
        };
        poly = poly
            .and_then(|q| {
                q.clip(Half {
                    line: line(s),
                    ge: true,
                })
            })
            .and_then(|q| {
                q.clip(Half {
                    line: line(r),
                    ge: false,
                })
            });
    }
    Ok(poly.and_then(|q| q.vertices()).map(|vertices| Bounds {
        vertices,
        sent0,
        device0,
    }))
}

impl Bounds {
    pub fn fit(pings: &[Ping]) -> Result<Self, Error> {
        if pings.is_empty() {
            return Err(Error::NoPings);
        }
        for (i, w) in pings.windows(2).enumerate() {
            if let [a, b] = w
                && b.device <= a.device
            {
                return Err(Error::Order { index: i + 1 });
            }
        }
        if let Some(i) = pings.iter().position(|p| p.received < p.sent) {
            return Err(Error::Order { index: i });
        }
        if let Some(b) = constraints(pings, None)? {
            return Ok(b);
        }
        let culprits = (0..pings.len())
            .filter(|&i| matches!(constraints(pings, Some(i)), Ok(Some(_))))
            .collect();
        Err(Error::Inconsistent { culprits })
    }

    #[must_use]
    pub fn map(&self, t: u64) -> (i64, i64) {
        let dt = i128::from(t) - i128::from(self.device0);
        let values = self
            .vertices
            .iter()
            .map(|v| (v.num_a + v.num_b * dt, v.den));
        let less = |x: &(i128, i128), y: &(i128, i128)| (x.0 * y.1).cmp(&(y.0 * x.1));
        let lo = values
            .clone()
            .min_by(less)
            .map_or(0, |(n, d)| n.div_euclid(d));
        let hi = values
            .max_by(less)
            .map_or(0, |(n, d)| -((-n).div_euclid(d)));
        let to_i64 = |v: i128| {
            i64::try_from(v + i128::from(self.sent0)).unwrap_or(if v < 0 {
                i64::MIN
            } else {
                i64::MAX
            })
        };
        (to_i64(lo), to_i64(hi))
    }

    #[must_use]
    pub fn width(&self, t: u64) -> i64 {
        let (lo, hi) = self.map(t);
        hi.saturating_sub(lo)
    }

    #[must_use]
    pub fn unmap(&self, h: i64) -> (u64, u64) {
        const TOP: u64 = 1 << 62;
        let first = |pred: &dyn Fn(u64) -> bool| {
            let (mut lo, mut hi) = (0, TOP);
            while lo < hi {
                let m = lo + (hi - lo) / 2;
                if pred(m) {
                    hi = m;
                } else {
                    lo = m + 1;
                }
            }
            lo
        };
        let least = first(&|t| self.map(t).1 >= h);
        let greatest = first(&|t| self.map(t).0 > h).saturating_sub(1);
        (least, greatest)
    }
}

#[must_use]
pub fn ticks_to_us(t: i64, freq: i64) -> i64 {
    let v = (i128::from(t) * 1_000_000).div_euclid(i128::from(freq.max(1)));
    i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX })
}

#[must_use]
pub fn deadline(pings: &[Ping], checked: i64, length_ms: u64) -> Option<u64> {
    let bounds = Bounds::fit(pings).ok()?;
    let (least, _) = bounds.unmap(checked);
    let us = u128::from(length_ms) * 1000;
    let short = us * (1_000_000 - RATE_PPM.unsigned_abs()) / 1_000_000;
    least.checked_add(u64::try_from(short).ok()?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn even_pings(ppm: i64, delay: i64) -> Vec<Ping> {
        (0..10)
            .map(|k| {
                let mid = k * 100_000;
                let device = 5_000_000 + mid + mid * ppm / 1_000_000;
                Ping {
                    sent: mid - delay,
                    device: u64::try_from(device).unwrap(),
                    received: mid + delay,
                }
            })
            .collect()
    }

    #[test]
    fn a_deadline_ends_no_later_than_its_length_after_the_check() {
        for ppm in [-900, 0, 900] {
            let p = even_pings(ppm, 300);
            for checked in [900_000, 1_500_000, 20_000_000] {
                let d = deadline(&p, checked, 250).unwrap();
                let device_at_check = 5_000_000 + checked + checked * ppm / 1_000_000;
                let ahead = i64::try_from(d).unwrap() - device_at_check;
                let host_ahead = ahead * 1_000_000 / (1_000_000 + ppm);
                assert!(host_ahead <= 250_000, "{ppm} {checked}: {host_ahead}");
                let slack = 1_000 + (checked - 900_000) * 2_000 / 1_000_000;
                assert!(
                    host_ahead >= 250_000 - slack,
                    "{ppm} {checked}: {host_ahead}"
                );
            }
        }
        assert_eq!(deadline(&[], 0, 250), None);
        assert_eq!(ticks_to_us(25, 10), 2_500_000);
        assert_eq!(ticks_to_us(-1, 3), -333_334);
    }

    pub(crate) struct Truth {
        pub k: i64,
    }

    pub(crate) const HOST0: i64 = 1_000_000_000;
    pub(crate) const DEVICE0: u64 = 7_000_000;
    pub(crate) const STEP: u64 = 100_000;

    impl Truth {
        pub(crate) fn host(&self, d: u64) -> i64 {
            let dt = i64::try_from(d - DEVICE0).unwrap();
            HOST0 + dt * (5000 + self.k) / 5000
        }

        pub(crate) fn pings(
            &self,
            count: usize,
            delays: impl Fn(usize) -> (i64, i64),
        ) -> Vec<Ping> {
            (0..count)
                .map(|i| {
                    let d = DEVICE0 + STEP * u64::try_from(i).unwrap();
                    let (out, back) = delays(i);
                    Ping {
                        sent: self.host(d) - out,
                        device: d,
                        received: self.host(d) + back,
                    }
                })
                .collect()
        }
    }

    fn step_delays(i: usize) -> (i64, i64) {
        if i < 600 { (3_000, 100) } else { (100, 3_000) }
    }

    fn assert_contains_truth(bounds: &Bounds, truth: &Truth) {
        for (i, width) in [
            (0, 3_200),
            (1, 3_200),
            (599, 3_200),
            (600, 3_200),
            (1199, 3_200),
            (1300, 6_000),
        ] {
            let t = DEVICE0 + STEP * i + 45_000;
            let (lo, hi) = bounds.map(t);
            let want = truth.host(t);
            assert!(lo <= want && want <= hi, "{t}: {want} not in [{lo}, {hi}]");
            assert!(hi - lo < width, "{t}: width {}", hi - lo);
        }
    }

    #[test]
    fn asymmetric_delays_and_rate_errors_keep_the_truth() {
        for k in [1, -1, 0] {
            let truth = Truth { k };
            let reversed = |i| {
                let (out, back) = step_delays(i);
                (back, out)
            };
            for pings in [truth.pings(1200, step_delays), truth.pings(1200, reversed)] {
                let bounds = Bounds::fit(&pings).unwrap();
                assert_contains_truth(&bounds, &truth);
            }
        }
    }

    #[test]
    fn a_fitted_rate_then_offset_excludes_the_truth_where_the_set_does_not() {
        let truth = Truth { k: 0 };
        let pings = truth.pings(1200, step_delays);
        let n = i128::try_from(pings.len()).unwrap();
        let x = |p: &Ping| i128::from(p.device) - i128::from(DEVICE0);
        let y = |p: &Ping| i128::from(p.sent) + i128::from(p.received);
        let (sx, sy) = pings.iter().fold((0, 0), |(a, b), p| (a + x(p), b + y(p)));
        let sxy: i128 = pings
            .iter()
            .map(|p| (n * x(p) - sx) * (n * y(p) - sy))
            .sum();
        let sxx: i128 = pings.iter().map(|p| (n * x(p) - sx).pow(2)).sum();
        let (bn, bd) = (sxy, 2 * sxx);
        assert!(
            bn * 1_000_000 > bd * 1_000_030,
            "the fit is biased above 30 ppm"
        );
        let off = |t: i64, p: &Ping| i128::from(t) * bd - bn * x(p);
        let lo = pings.iter().map(|p| off(p.sent, p)).max().unwrap();
        let hi = pings.iter().map(|p| off(p.received, p)).min().unwrap();
        let want = i128::from(truth.host(DEVICE0)) * bd;
        assert!(
            !(lo <= want && want <= hi),
            "the fitted method kept the truth"
        );
        let bounds = Bounds::fit(&pings).unwrap();
        let (l, h) = bounds.map(DEVICE0);
        assert!(l <= HOST0 && HOST0 <= h);
    }

    #[test]
    fn one_late_pong_makes_the_set_empty_and_is_named() {
        let truth = Truth { k: 1 };
        let mut pings = truth.pings(200, |_| (100, 100));
        pings[100].device += 5_000;
        assert_eq!(
            Bounds::fit(&pings).unwrap_err(),
            Error::Inconsistent {
                culprits: vec![100]
            }
        );
    }

    #[test]
    fn out_of_order_pings_are_refused() {
        let truth = Truth { k: 0 };
        let mut pings = truth.pings(10, |_| (100, 100));
        pings[3].device = pings[2].device;
        assert_eq!(Bounds::fit(&pings).unwrap_err(), Error::Order { index: 3 });
        assert_eq!(Bounds::fit(&[]).unwrap_err(), Error::NoPings);
    }

    #[test]
    fn a_host_time_maps_back_to_device_times_around_the_truth() {
        let truth = Truth { k: 1 };
        let bounds = Bounds::fit(&truth.pings(200, |_| (300, 200))).unwrap();
        for d in [DEVICE0 + 1_000_000, DEVICE0 + 12_345_678] {
            let (lo, hi) = bounds.unmap(truth.host(d));
            assert!(lo <= d && d <= hi, "{d} not in [{lo}, {hi}]");
            assert!(hi - lo < 1_000, "width {}", hi - lo);
            assert!(bounds.map(lo).1 >= truth.host(d));
            assert!(bounds.map(hi).0 <= truth.host(d));
        }
    }

    #[test]
    fn ticks_round_outwards() {
        let p = Ping::from_ticks(15, 0, 15, 10_000_000);
        assert_eq!((p.sent, p.received), (1, 2));
        let n = Ping::from_ticks(-15, 0, -15, 10_000_000);
        assert_eq!((n.sent, n.received), (-2, -1));
    }
}
