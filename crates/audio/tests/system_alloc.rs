mod counting;
mod system_rig;

use std::sync::Arc;

use audio::{GenId, SystemGeneration, SystemKind, SystemVoices};
use system_rig::{RATE, Rig, constant};

#[global_allocator]
static GLOBAL: counting::Counting = counting::Counting;

const STEPS: u64 = 3_000;
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
const EVERY: u64 = 10;

#[test]
fn system_steps_neither_allocate_nor_free() {
    let scratch = constant(2_000, 2_400);
    let folder = constant(1_500, 2_400);
    let select = constant(1_000, 4_800);
    let decide = constant(3_000, 960);
    let result = constant(500, 4_800);
    let picks: Vec<SystemGeneration> = (0..STEPS / EVERY + 2)
        .map(|k| {
            let g = SystemGeneration::new(GenId(1_000 * (k + 1)), RATE)
                .with(SystemKind::Scratch, Arc::clone(&scratch))
                .with(SystemKind::FolderOpen, Arc::clone(&folder))
                .with(SystemKind::Select, Arc::clone(&select))
                .with(SystemKind::Clear, Arc::clone(&result))
                .with(SystemKind::Fail, Arc::clone(&result));
            if k % 2 == 0 {
                g.with(SystemKind::Decide, Arc::clone(&decide))
            } else {
                g
            }
        })
        .collect();
    let mut picks = picks.into_iter();
    let mut empty = Some(SystemGeneration::empty(GenId(u64::MAX - 1)));
    let mut returned: Vec<SystemGeneration> = Vec::with_capacity(picks.len() + 4);
    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    let mut buf = vec![0.0_f32; 2 * 480];
    let mut seq = 0_u64;
    let mut current = GenId(0);
    let mut blocked = 0;
    let mut reserved = 0;
    let mut waited = false;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    counting::track(true);
    counting::self_check();
    let (allocations, frees) = (counting::allocations(), counting::frees());
    for step in 0..STEPS {
        let mut next = || {
            seq += 1;
            seq
        };
        if step % EVERY == 0 && step < STEPS - 400 {
            let g = picks.next().unwrap();
            let id = g.id();
            let n = next();
            rig.looped(n, SystemKind::Select, id);
            let n = next();
            rig.start(n, SystemKind::FolderOpen);
            let n = next();
            rig.start(n, SystemKind::Scratch);
            let n = next();
            rig.start(n, SystemKind::Decide);
            let n = next();
            rig.install(n, g);
            let n = next();
            rig.start(n, SystemKind::Decide);
            current = id;
        }
        if step % EVERY == 3 {
            let n = next();
            for kind in [
                SystemKind::Select,
                SystemKind::Scratch,
                SystemKind::FolderOpen,
                SystemKind::Clear,
                SystemKind::Fail,
                SystemKind::Decide,
            ] {
                rig.stop(n, kind);
            }
        }
        if step % EVERY == 7 {
            let n = next();
            rig.looped(n, SystemKind::Clear, current);
            for _ in 0..2 {
                let n = next();
                rig.start(n, SystemKind::Fail);
                let n = next();
                rig.looped(n, SystemKind::Clear, current);
                let n = next();
                rig.start(n, SystemKind::Decide);
            }
        }
        if step % EVERY == 5 {
            for _ in 0..40 {
                let n = next();
                rig.start(n, SystemKind::FolderOpen);
            }
            for _ in 0..3 {
                let n = next();
                rig.start(n, SystemKind::Scratch);
            }
            rig.tone = true;
        }
        if step % EVERY == 6 {
            let n = next();
            rig.looped(n, SystemKind::Select, current);
            let n = next();
            rig.start(n, SystemKind::Scratch);
        }
        if step % 500 == 250 && step < STEPS - 400 {
            let g = picks.next().unwrap();
            let n = next();
            rig.install(n, g);
            blocked += 1;
        }
        if step == STEPS - 300 {
            let n = next();
            rig.install(n, empty.take().unwrap());
            let n = next();
            rig.start(n, SystemKind::Decide);
        }
        if step == STEPS - 100 {
            voices.fail();
        }
        let cutoff = if step % 2 == 1 { seq - 1 } else { seq };
        rig.apply(&mut voices, cutoff);
        reserved = reserved.max(voices.reserved_sounding());
        waited |= voices.restart_waiting();
        if step < STEPS - 100 {
            let frames = 480 - usize::try_from(step % 3).unwrap() * 100;
            voices.mix_into(&mut buf[..2 * frames], 0.5);
        }
        rig.sweep(&mut voices);
        while let Ok(g) = rig.returns_rx.pop() {
            returned.push(g);
        }
    }
    let counted = (
        counting::allocations() - allocations,
        counting::frees() - frees,
    );
    counting::track(false);
    assert_eq!(counted, (0, 0), "allocations and frees in the window");
    assert!(voices.refused() > 0);
    assert!(reserved >= 3, "{reserved} reserved voices at most");
    assert!(waited, "a scroll restart waited for the floor");
    assert!(voices.install_waits() > 0 && blocked > 0);
    assert!(returned.len() > 200, "{} returned", returned.len());
    assert_eq!(
        voices.current(),
        Some(GenId(u64::MAX - 1)),
        "the empty install"
    );
    drop(returned);
}

fn select(id: u64, sound: &Arc<audio::Sound>) -> SystemGeneration {
    SystemGeneration::new(GenId(id), RATE).with(SystemKind::Select, Arc::clone(sound))
}

#[test]
fn a_full_return_ring_holds_every_generation() {
    let sound = constant(1_000, 48_000);
    let gens: Vec<SystemGeneration> = (1..=6).map(|id| select(id, &sound)).collect();
    let mut gens = gens.into_iter();
    let empty = SystemGeneration::empty(GenId(10));
    let mut back: Vec<SystemGeneration> = Vec::with_capacity(8);
    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    let mut buf = vec![0.0_f32; 2 * 480];
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    counting::track(true);
    counting::self_check();
    let (allocations, frees) = (counting::allocations(), counting::frees());
    for seq in 1..=4 {
        rig.install(seq, gens.next().unwrap());
        rig.apply(&mut voices, seq);
    }
    assert_eq!(voices.current(), Some(GenId(4)));
    assert_eq!(rig.returns_tx.slots(), 0, "the ring is full");
    rig.install(5, gens.next().unwrap());
    let report = rig.apply(&mut voices, 5);
    assert!(report.blocked);
    assert_eq!((report.installed, voices.install_waits()), (None, 1));
    assert_eq!(voices.current(), Some(GenId(4)));
    assert_eq!(rig.installs_rx.slots(), 1, "5 still queued");
    back.push(rig.returns_rx.pop().unwrap());
    let report = rig.apply(&mut voices, 5);
    assert_eq!(report.installed, Some(GenId(5)));
    assert_eq!(rig.returns_tx.slots(), 0, "full again");
    rig.looped(6, SystemKind::Select, GenId(5));
    rig.install(7, gens.next().unwrap());
    rig.apply(&mut voices, 7);
    voices.mix_into(&mut buf, 0.5);
    assert_eq!(
        (voices.current(), voices.retired()),
        (Some(GenId(6)), Some(GenId(5)))
    );
    rig.stop(8, SystemKind::Select);
    rig.apply(&mut voices, 8);
    rig.sweep(&mut voices);
    assert_eq!(voices.retired(), Some(GenId(5)), "kept, not lost");
    rig.install(9, empty);
    for kind in SystemKind::ALL {
        rig.stop(9, kind);
    }
    rig.tone = true;
    let report = rig.apply(&mut voices, 9);
    assert!(report.blocked);
    assert!(voices.tone_held() && !voices.tone_sounding());
    assert_eq!(voices.install_waits(), 2);
    while let Ok(g) = rig.returns_rx.pop() {
        back.push(g);
    }
    rig.sweep(&mut voices);
    let report = rig.apply(&mut voices, 9);
    assert!(!report.blocked);
    assert_eq!(report.installed, Some(GenId(10)));
    assert!(voices.tone_sounding());
    voices.mix_into(&mut buf, 0.5);
    rig.sweep(&mut voices);
    let counted = (
        counting::allocations() - allocations,
        counting::frees() - frees,
    );
    counting::track(false);
    assert_eq!(counted, (0, 0), "allocations and frees in the window");
    let mut ids: Vec<GenId> = back.iter().map(SystemGeneration::id).collect();
    ids.extend(rig.returned());
    ids.sort();
    assert_eq!(ids, (1..=6).map(GenId).collect::<Vec<_>>());
    assert_eq!(voices.current(), Some(GenId(10)));
}

#[test]
fn song_preview_steps_neither_allocate_nor_free() {
    let bgm = audio::SystemGeneration::new(GenId(1), RATE)
        .with(SystemKind::Select, constant(1_000, 4_800));
    let previews: Vec<Arc<audio::Sound>> =
        (0..8).map(|k| constant(2_000, 2_000 + 1_000 * k)).collect();
    let (mut tx, mut rx) = rtrb::RingBuffer::<audio::PreviewStart>::new(audio::PREVIEW_STARTS);
    let mut voices = SystemVoices::new(RATE);
    let mut rig = Rig::new();
    rig.install(1, bgm);
    rig.looped(2, SystemKind::Select, GenId(1));
    rig.apply(&mut voices, 2);
    let mut buf = vec![0.0_f32; 2 * 480];
    let mut seq = 2_u64;
    let mut stop = 0_u64;
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    counting::track(true);
    counting::self_check();
    let (allocations, frees) = (counting::allocations(), counting::frees());
    for step in 0..STEPS {
        let k = usize::try_from(step / 40).unwrap() % previews.len();
        if step % 40 == 0 {
            seq += 1;
            let _ = tx.push(audio::PreviewStart {
                sound: Arc::clone(&previews[k]),
                seq,
            });
        }
        if step % 40 == 30 && step % 80 == 30 {
            seq += 1;
            stop = seq;
        }
        if step % 40 == 35 {
            let _ = tx.push(audio::PreviewStart {
                sound: Arc::clone(&previews[k]),
                seq: stop.saturating_sub(1),
            });
        }
        if step == STEPS - 100 {
            voices.fail();
        }
        rig.apply(&mut voices, seq);
        voices.apply_previews(stop, rx.slots(), &mut rx);
        voices.mix_into(&mut buf, 0.5);
    }
    let counted = (
        counting::allocations() - allocations,
        counting::frees() - frees,
    );
    counting::track(false);
    assert_eq!(counted, (0, 0), "allocations and frees in the window");
    assert!(
        voices.previews_played() > 10,
        "{}",
        voices.previews_played()
    );
    assert_eq!(voices.preview_state(), None);
    for p in &previews {
        assert_eq!(Arc::strong_count(p), 1);
    }
}
