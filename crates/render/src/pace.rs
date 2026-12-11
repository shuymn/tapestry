#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

#[derive(Debug)]
pub(crate) struct Pacer<I> {
    pending: Option<I>,
}

impl<I> Default for Pacer<I> {
    fn default() -> Self {
        Self { pending: None }
    }
}

impl<I> Pacer<I> {
    pub(crate) fn admit(&mut self, wait: impl FnOnce(&I) -> bool) -> bool {
        match &self.pending {
            None => true,
            Some(index) if wait(index) => {
                self.pending = None;
                true
            }
            Some(_) => false,
        }
    }

    pub(crate) fn submitted(&mut self, index: I) {
        self.pending = Some(index);
    }
}

#[cfg(test)]
mod tests {
    use super::Pacer;

    fn run(slow: u32) {
        let mut pacer = Pacer::default();
        let (mut submitted, mut done, mut skipped) = (0_u32, 0_u32, 0_u32);
        let mut waits = 0;
        for _ in 0..1_000 {
            let admitted = pacer.admit(|&index: &u32| {
                waits += 1;
                let finished = waits >= slow;
                if finished {
                    assert_eq!(index, submitted, "waits for the last frame");
                    done = index;
                }
                finished
            });
            if admitted {
                submitted += 1;
                waits = 0;
                pacer.submitted(submitted);
            } else {
                skipped += 1;
            }
            assert!(submitted - done <= 1, "{submitted} submitted, {done} done");
        }
        assert!(submitted > 1);
        if slow > 1 {
            assert!(skipped > 0);
        } else {
            assert_eq!(skipped, 0);
        }
    }

    #[test]
    fn a_frame_waits_for_the_one_before() {
        run(1);
    }

    #[test]
    fn a_slow_gpu_skips_frames_instead_of_queueing_them() {
        run(2);
        run(7);
    }

    #[test]
    fn a_timed_out_frame_stays_pending() {
        let mut pacer = Pacer::default();
        assert!(pacer.admit(|_: &u8| unreachable!("nothing pending")));
        pacer.submitted(1);
        assert!(!pacer.admit(|&i| {
            assert_eq!(i, 1);
            false
        }));
        assert!(!pacer.admit(|&i| {
            assert_eq!(i, 1);
            false
        }));
        assert!(pacer.admit(|&i| i == 1));
        assert!(pacer.admit(|_| unreachable!("nothing pending")));
    }
}
