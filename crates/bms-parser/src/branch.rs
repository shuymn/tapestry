use crate::{LoadError, Warning, WarningKind};

#[derive(Clone, Copy, Debug)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub const fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn draw(&mut self, n: u32) -> u32 {
        let r = self.next() % u64::from(n);
        u32::try_from(r).map_or(n, |r| r + 1)
    }
}

#[derive(Clone, Copy, Debug)]
struct Flag {
    active: bool,
    taken: bool,
    random: usize,
}

#[derive(Debug)]
pub struct Branches {
    rng: SplitMix64,
    randoms: Vec<usize>,
    flags: Vec<Flag>,
    warned_stacked: bool,
    warned_orphan: bool,
    pub results: Vec<u32>,
    pub seeded: bool,
}

impl Branches {
    pub const fn new(seed: u64) -> Self {
        Self {
            rng: SplitMix64::new(seed),
            randoms: Vec::new(),
            flags: Vec::new(),
            warned_stacked: false,
            warned_orphan: false,
            results: Vec::new(),
            seeded: false,
        }
    }

    pub fn active(&self) -> bool {
        self.flags.last().is_none_or(|f| f.active)
    }

    // Source: SF-007
    pub fn directive(
        &mut self,
        name: &str,
        value: &str,
        line: usize,
        warnings: &mut Vec<Warning>,
    ) -> Result<bool, LoadError> {
        let warn = |warnings: &mut Vec<Warning>, kind| {
            warnings.push(Warning {
                line: Some(line),
                kind,
            });
        };
        match name {
            "RANDOM" | "SETRANDOM" => {
                let random = name == "RANDOM";
                let what = if random { "#RANDOM" } else { "#SETRANDOM" };
                let n = positive_integer(value, line, what)?;
                let v = if random { self.rng.draw(n) } else { n };
                self.seeded |= random;
                self.randoms.push(self.results.len());
                self.results.push(v);
            }
            "IF" => {
                let k = positive_integer(value, line, "#IF")?;
                match self.randoms.last().map(|&i| (self.results[i], i)) {
                    None => {
                        if !std::mem::replace(&mut self.warned_orphan, true) {
                            warn(warnings, WarningKind::UnmatchedDirective("#IF"));
                        }
                    }
                    Some((v, random)) => {
                        if self.flags.last().is_some_and(|f| f.random == random)
                            && !std::mem::replace(&mut self.warned_stacked, true)
                        {
                            warn(warnings, WarningKind::UnclosedIf);
                        }
                        self.flags.push(Flag {
                            active: v == k,
                            taken: v == k,
                            random,
                        });
                    }
                }
            }
            "ELSE" => {
                if let Some(f) = self.flags.last_mut() {
                    f.active = !f.taken;
                    f.taken = true;
                } else {
                    warn(warnings, WarningKind::UnmatchedDirective("#ELSE"));
                }
            }
            "ENDIF" => {
                if self.flags.pop().is_none() {
                    warn(warnings, WarningKind::UnmatchedDirective("#ENDIF"));
                }
            }
            "ENDRANDOM" => {
                if self.randoms.pop().is_none() {
                    warn(warnings, WarningKind::UnmatchedDirective("#ENDRANDOM"));
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn finish(self, warnings: &mut Vec<Warning>) -> (Vec<u32>, bool) {
        if !self.flags.is_empty() {
            warnings.push(Warning {
                line: None,
                kind: WarningKind::UnclosedIf,
            });
        }
        (self.results, self.seeded)
    }
}

fn positive_integer(text: &str, line: usize, what: &'static str) -> Result<u32, LoadError> {
    text.parse::<i32>()
        .ok()
        .filter(|&n| n > 0)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(LoadError::InvalidValue {
            line,
            what,
            reason: "not a positive integer",
        })
}

#[cfg(test)]
mod tests {
    use super::SplitMix64;

    #[test]
    fn splitmix64_matches_the_published_stream() {
        let mut rng = SplitMix64::new(1_234_567);
        let expected = [
            6_457_827_717_110_365_317,
            3_203_168_211_198_807_973,
            9_817_491_932_198_370_423,
            4_593_380_528_125_082_431,
            16_408_922_859_458_223_821,
        ];
        for e in expected {
            assert_eq!(rng.next(), e);
        }
    }
}
