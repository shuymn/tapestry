mod common;
mod font_support;
mod outline_support;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{GAUGES, context, input, offscreen, read_back, view};
use outline_support::{FontRec, Value, default_font, distance_field, text, ttf};
use render::text::MenuText;
use render::{
    AttemptInput, AttemptText, FillStep, LabelBook, LabelJob, LabelStore, LabelWorker, LineBounds,
    LineFit, LineLayout, OutlineText, Renderer, Settled, SkinBundle, SkinError, TextResidency,
    text_upload_bound,
};
use skin_model::{ChartText, DecisionStrings, ResultLabels, ScreenKind, TextRequest, TextSlots};

fn chart() -> Chart {
    ChartBuilder::new(120_000).build().unwrap()
}

fn labels<'a>(title: &'a str, artist: &'a str) -> ChartText<'a> {
    ChartText {
        title,
        subtitle: "",
        artist,
        subartist: "",
        genre: "",
    }
}

#[derive(Debug)]
struct Counting {
    inner: OutlineText,
    layouts: AtomicU32,
    rasters: AtomicU32,
}

impl AttemptText for Counting {
    fn layout(&self, req: &TextRequest, em_px: f32, bounds: LineBounds) -> LineFit {
        self.layouts.fetch_add(1, Ordering::SeqCst);
        self.inner.layout(req, em_px, bounds)
    }

    fn raster(&self, layout: &LineLayout, out: &mut [u8]) -> Result<(), SkinError> {
        self.rasters.fetch_add(1, Ordering::SeqCst);
        self.inner.raster(layout, out)
    }

    fn resident(&self) -> TextResidency {
        self.inner.resident()
    }
}

fn counted(r: &Renderer, dir: &Path) -> (Arc<SkinBundle>, Arc<Counting>) {
    let default = default_font();
    let mut kept = None;
    let b = outline_support::bundle_with(r, dir, |skin| {
        let c = Arc::new(Counting {
            inner: outline_support::producer(skin, &default).unwrap(),
            layouts: AtomicU32::new(0),
            rasters: AtomicU32::new(0),
        });
        kept = Some(Arc::clone(&c));
        c
    });
    (b, kept.unwrap())
}

fn stage(
    r: &mut Renderer,
    b: &Arc<SkinBundle>,
    text: &ChartText<'_>,
    request: u64,
) -> render::PreparedToken {
    let chart = chart();
    let ctx = context(&GAUGES, false);
    let a = AttemptInput {
        chart: &chart,
        context: &ctx,
        text,
        target: r.target(),
    };
    r.stage(b, &a, request).unwrap()
}

fn frame(r: &mut Renderer) -> Vec<u8> {
    let v = view(0, 0);
    let timing = r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
    assert!(timing.presented());
    read_back(r)
}

fn lit(p: &[u8]) -> Option<([u32; 4], usize)> {
    let mut b: Option<[u32; 4]> = None;
    let mut n = 0;
    for (i, px) in p.as_chunks::<4>().0.iter().enumerate() {
        if px[..3].iter().all(|&c| c == 0) {
            continue;
        }
        n += 1;
        let (x, y) = (
            u32::try_from(i % 1_920).unwrap(),
            u32::try_from(i / 1_920).unwrap(),
        );
        b = Some(b.map_or([x, y, x + 1, y + 1], |[l, t, r, bo]| {
            [l.min(x), t.min(y), r.max(x + 1), bo.max(y + 1)]
        }));
    }
    b.map(|b| (b, n))
}

fn title_skin() -> tempfile::TempDir {
    outline_support::folder(
        &[("ttf.ttf", font_support::build(&font_support::latin("Skin")))],
        &[ttf()],
        &[text("f", 100, Value::Ref(10), [100, 100, 1_000, 100])],
    )
}

#[test]
fn imported_ttf_text_draws() {
    let mut r = offscreen(1_920, 1_080);
    let dir = title_skin();
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    let token = stage(&mut r, &b, &labels("AB", ""), 1);
    r.commit(token).unwrap();
    assert!(r.text_report().notes.is_empty());
    let (bounds, n) = lit(&frame(&mut r)).expect("the title drew nothing");
    let [l, t, right, bottom] = bounds;
    assert!((104..=106).contains(&l), "{bounds:?}");
    assert!(
        (99..=101).contains(&t) && (169..=171).contains(&bottom),
        "{bounds:?}"
    );
    assert!((176..=178).contains(&right), "{bounds:?}");
    assert!(n > 2 * 30 * 70 - 400, "{n}");
    let token = stage(&mut r, &b, &labels("W", ""), 2);
    r.commit(token).unwrap();
    let (other, _) = lit(&frame(&mut r)).unwrap();
    assert_ne!(other, bounds);
}

#[test]
fn distance_field_font_draws_default() {
    let mut r = offscreen(1_920, 1_080);
    let dir = outline_support::folder(
        &[],
        &[distance_field()],
        &[text("d", 100, Value::Ref(10), [100, 100, 1_000, 100])],
    );
    assert!(!dir.path().join("d.fnt").exists());
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    let token = stage(&mut r, &b, &labels("A", ""), 1);
    r.commit(token).unwrap();
    let ([_, t, _, bottom], _) = lit(&frame(&mut r)).expect("D13 drew nothing");
    assert!(
        (89..=91).contains(&t) && (159..=161).contains(&bottom),
        "{t} {bottom}"
    );
}

#[test]
fn commit_adopts_cache() {
    let mut r = offscreen(1_920, 1_080);
    let dir = title_skin();
    let (b, c) = counted(&r, dir.path());
    let token = stage(&mut r, &b, &labels("AB", ""), 1);
    r.commit(token).unwrap();
    let rastered = c.rasters.load(Ordering::SeqCst);
    assert_eq!(rastered, 1);
    let token = stage(&mut r, &b, &labels("AB", ""), 2);
    r.commit(token).unwrap();
    assert_eq!(c.rasters.load(Ordering::SeqCst), rastered);
    assert_eq!(r.text_report().counts.hits, 1);
    assert!(lit(&frame(&mut r)).is_some());
}

fn blocks() -> Vec<u8> {
    let mut s = font_support::latin("Blocks");
    for n in 0..6 {
        s.glyphs[usize::from(font_support::capital(n))] = font_support::Glyph {
            advance: 7_850,
            rect: Some([0, 0, 7_800, 3_500]),
        };
    }
    font_support::build(&s)
}

fn block_skin() -> tempfile::TempDir {
    outline_support::folder(
        &[("ttf.ttf", blocks())],
        &[FontRec { ..ttf() }],
        &[
            text("f", 256, Value::Ref(10), [0, 0, 100, 256]),
            text("f", 256, Value::Ref(16), [0, 400, 100, 256]),
        ],
    )
}

#[test]
fn stage_then_commit_pins_attempt_and_discard_releases() {
    let mut r = offscreen(1_920, 1_080);
    let dir = block_skin();
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    assert_eq!(b.side(), 2_048);
    let token = stage(&mut r, &b, &labels("A", "B"), 1);
    r.commit(token).unwrap();
    let installed = frame(&mut r);
    assert!(lit(&installed).is_some());
    let full = r.text_report().upload_bytes;

    stage(&mut r, &b, &labels("C", "D"), 2);
    let report = r.text_report();
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(report.counts.evictions, 0);
    assert!(report.counts.rounds >= 4, "{:?}", report.counts);
    assert_eq!(report.counts.placements, 2);
    assert!(
        report.upload_bytes > 0 && report.upload_bytes < full / 8,
        "{report:?}"
    );
    assert!(report.upload_bytes <= text_upload_bound(2_048));
    assert_eq!(frame(&mut r), installed);

    r.discard();
    stage(&mut r, &b, &labels("E", "F"), 3);
    let report = r.text_report();
    assert!(report.counts.evictions >= 1, "{:?}", report.counts);
    assert_eq!(frame(&mut r), installed);
}

#[test]
fn witness_terms_are_disjoint() {
    let mut r = offscreen(1_920, 1_080);
    let dir = title_skin();
    let default = default_font();
    let b = outline_support::bundle_in(&r, dir.path(), &default);
    let token = stage(&mut r, &b, &labels("AB", ""), 1);
    r.commit(token).unwrap();
    let m = r.memory();
    let font = u64::try_from(font_support::build(&font_support::latin("Skin")).len()).unwrap();
    let resident = b.text_residency().unwrap();
    assert_eq!(resident.skin_fonts, font);
    assert_eq!(m.default_font, default.bytes());
    assert_eq!(m.default_font, resident.default_font);
    assert!(m.committed_cpu >= font);
    assert!(m.text_cache > 0 && m.text_scratch > 0);
    assert_eq!(m.text_upload, r.text_report().upload_bytes);
    assert_eq!(m.staged_text_cache, 0);
    assert_eq!(m.text_mask, render::MAX_TEXT_MASK_BYTES);
    assert_eq!(render::MAX_TEXT_MASK_BYTES, 4_177_920);
    assert_eq!(m.text_scratch, 4_177_920 + 23_848_960);
    let without = render::MemoryWitness { text_mask: 0, ..m };
    assert_eq!(m.total(), without.total() + render::MAX_TEXT_MASK_BYTES);

    let decision = outline_support::decision_folder(
        &[("ttf.ttf", font_support::build(&font_support::latin("Skin")))],
        &[ttf()],
        &[
            text("f", 18, Value::Ref(10), [100, 100, 1_200, 18]),
            text("f", 24, Value::Ref(16), [100, 300, 1_200, 24]),
        ],
    );
    let db = outline_support::decision_bundle_in(&r, decision.path(), &default);
    let token = r.install(ScreenKind::Decision, &db, 2).unwrap();
    r.commit(token).unwrap();
    let before = r.memory();
    let plan = Arc::new(r.decision_rows().unwrap().unwrap());
    let (tx, rx) = mpsc::channel();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = tx.send(());
    });
    let worker = LabelWorker::for_bundle(&db, Some(wake)).unwrap();
    let mut store = LabelStore::new(LabelBook::shared([1_920, 1_080]));
    let job = |generation: u64, title: &str| {
        LabelJob::new(
            generation,
            title.into(),
            1,
            DecisionStrings::new(&ResultLabels {
                title: title.to_owned(),
                artist: "AB".to_owned(),
                ..ResultLabels::default()
            }),
            Arc::clone(&plan),
        )
    };
    let staged = |store: &mut LabelStore, r: &Renderer, generation: u64, title: &str| {
        store.post(&worker, job(generation, title), &mut || {
            r.watch_completion()
        });
        rx.recv_timeout(Duration::from_secs(60)).unwrap();
        worker.take().unwrap().unwrap()
    };
    let a = staged(&mut store, &r, 1, "A");
    store.offer(a);
    store.claim().unwrap();
    while r.write_decision_labels(&mut store) == FillStep::Wrote {}
    let _ = r.gpu().device().poll(wgpu::PollType::wait_indefinitely());
    assert!(matches!(
        r.settle_decision_labels(&mut store).unwrap(),
        Settled::Published { .. }
    ));
    let bo = staged(&mut store, &r, 2, "B");
    store.offer(bo);
    store.claim().unwrap();
    assert_eq!(r.write_decision_labels(&mut store), FillStep::Complete);
    store.offer(worker.restage(&db, job(3, "C")).unwrap().unwrap());
    let d = store.memory(Some(&worker));
    assert!(d.labels > 0 && d.staged > 0 && d.upload > 0, "{d:?}");
    assert!(d.staged <= plan.staged_bound(), "{d:?}");
    assert!(d.upload <= render::DECISION_TEXT_WRITE_BUDGET);
    assert!(d.text_mask >= plan.mask_bound(), "{d:?}");
    let after = r.memory().with_decision(d);
    assert_eq!(
        (before.decision_labels, before.decision_staged),
        (0, 0),
        "the renderer's own witness leaves them out"
    );
    assert_eq!(
        (after.text_scratch, after.text_mask, after.text_upload),
        (before.text_scratch, before.text_mask, before.text_upload)
    );
    assert_eq!(after.text_cache, before.text_cache);
    assert_eq!(
        after.total(),
        before.total() + d.labels + d.staged + d.text_mask + d.upload
    );
}

fn steps() -> Vec<u8> {
    let mut s = font_support::latin("Steps");
    for n in 0..6_u16 {
        s.glyphs[usize::from(font_support::capital(n))] = font_support::Glyph {
            advance: 7_850,
            rect: Some([0, 0, 7_800, 3_500 - 200 * i16::try_from(n).unwrap()]),
        };
    }
    font_support::build(&s)
}

fn step_skin() -> tempfile::TempDir {
    outline_support::folder(
        &[("ttf.ttf", steps())],
        &[ttf()],
        &[
            text("f", 256, Value::Ref(10), [0, 0, 100, 256]),
            text("f", 256, Value::Ref(16), [0, 400, 100, 256]),
        ],
    )
}

fn loading_frame(r: &mut Renderer, menu: &MenuText) -> Vec<u8> {
    common::loading(r, menu, &common::loading_frame(1, TimeUs(0), TimeUs(0)))
}

fn prepare_loading(r: &mut Renderer, revision: u64, text: &ChartText<'_>) {
    r.prepare_loading_text(1, revision, TextSlots::ALL, text);
}

#[test]
fn attempt_pin_survives_loading() {
    let dir = step_skin();
    let mut r = offscreen(1_920, 1_080);
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    let token = stage(&mut r, &b, &labels("A", "B"), 1);
    r.commit(token).unwrap();
    let installed = frame(&mut r);
    let staged = stage(&mut r, &b, &labels("C", "D"), 2);
    assert!(r.text_report().counts.rounds > 1);

    r.enter_loading(1);
    prepare_loading(&mut r, 1, &labels("E", "F"));
    let report = r.text_report();
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(report.counts.evictions, 0, "{:?}", report.counts);
    assert!(report.counts.rounds > 1, "{:?}", report.counts);
    assert_eq!(report.counts.placements, 2);
    assert_eq!(frame(&mut r), installed);
    r.commit(staged).unwrap();
    let committed = frame(&mut r);

    let mut q = offscreen(1_920, 1_080);
    let qb = outline_support::bundle_in(&q, dir.path(), &default_font());
    let token = stage(&mut q, &qb, &labels("A", "B"), 1);
    q.commit(token).unwrap();
    let token = stage(&mut q, &qb, &labels("C", "D"), 2);
    q.commit(token).unwrap();
    assert_eq!(committed, frame(&mut q));
}

#[test]
fn staged_loading_lines_move_with_the_commit() {
    let dir = step_skin();
    let mut r = offscreen(1_920, 1_080);
    let menu = MenuText::new(&r);
    let a = outline_support::bundle_in(&r, dir.path(), &default_font());
    common::install(&mut r, &a, 1);
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    let staged = stage(&mut r, &b, &labels("C", "D"), 2);
    let on = render::LoadingOn::Staged(staged);
    let staged_frame = |r: &mut Renderer| {
        let f = common::loading_frame(1, TimeUs(0), TimeUs(0));
        let t = r.loading_frame_on(on, &f, Some(&menu)).unwrap().unwrap();
        assert!(t.presented());
        read_back(r)
    };
    staged_frame(&mut r);
    r.prepare_loading_text_on(on, 1, 1, TextSlots::ALL, &labels("A", "B"));
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let drawn = staged_frame(&mut r);
    assert!(
        lit(&drawn).is_some(),
        "the staged loading lines drew nothing"
    );
    let key = r.loading_text_key_on(on);
    assert!(key.is_some() && key != r.loading_text_key());

    r.commit(staged).unwrap();
    assert_eq!(r.loading_text_key(), key);
    assert_eq!(common::settle_text(&mut r), Ok(false));
    assert_eq!(loading_frame(&mut r, &menu), drawn);

    prepare_loading(&mut r, 2, &labels("E", "F"));
    let report = r.text_report();
    assert_eq!(report.counts.evictions, 0, "{:?}", report.counts);
    assert!(report.counts.rounds > 1, "{:?}", report.counts);
    assert_eq!(loading_frame(&mut r, &menu), drawn);
}

#[test]
fn a_reused_specialization_draws_with_no_upload() {
    let dir = step_skin();
    let mut r = offscreen(1_920, 1_080);
    let menu = MenuText::new(&r);
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    let token = stage(&mut r, &b, &labels("A", "B"), 1);
    r.commit(token).unwrap();
    let generation = r.resource_generation();
    let again = stage(&mut r, &b, &labels("C", "D"), 2);
    assert_eq!(r.resource_generation(), generation, "restaged in place");
    let on = render::LoadingOn::Staged(again);
    assert_eq!(r.loading_text_key_on(on), r.loading_text_key());
    let lifetime_2 = common::loading_frame(2, TimeUs(0), TimeUs(0));
    let staged = |r: &mut Renderer| {
        let t = r
            .loading_frame_on(on, &lifetime_2, Some(&menu))
            .unwrap()
            .unwrap();
        assert!(t.presented());
        read_back(r)
    };
    let before = staged(&mut r);
    r.prepare_loading_text_on(on, 2, 1, TextSlots::ALL, &labels("Beta", ""));
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let drawn = staged(&mut r);
    assert!(lit(&drawn).is_some());
    assert_ne!(drawn, before, "the lifetime's own text drawn");
    assert_eq!(r.resource_generation(), generation);
    assert_eq!(
        common::loading(&mut r, &menu, &lifetime_2),
        drawn,
        "the installed presentation"
    );
}

#[test]
fn loading_pins_survive_attempt() {
    let dir = step_skin();
    let mut r = offscreen(1_920, 1_080);
    let menu = MenuText::new(&r);
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    common::install(&mut r, &b, 1);
    r.enter_loading(1);
    prepare_loading(&mut r, 1, &labels("A", "B"));
    assert_eq!(r.text_report().counts.rounds, 1);

    stage(&mut r, &b, &labels("C", "D"), 2);
    assert_eq!(r.loading_text_in_hand(), None);
    let report = r.text_report();
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(report.counts.evictions, 0, "{:?}", report.counts);
    assert!(report.counts.rounds > 1, "{:?}", report.counts);
    let done = r.upload_boundary().text.expect("answered at the boundary");
    assert_eq!(done.result.ok(), Some(()));
    let drawn = loading_frame(&mut r, &menu);
    assert!(lit(&drawn).is_some(), "the loading lines drew nothing");

    stage(&mut r, &b, &labels("E", "F"), 3);
    let report = r.text_report();
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert!(report.counts.rounds > 1, "{:?}", report.counts);
    assert_eq!(loading_frame(&mut r, &menu), drawn);

    let mut q = offscreen(1_920, 1_080);
    let qmenu = MenuText::new(&q);
    let qb = outline_support::bundle_in(&q, dir.path(), &default_font());
    common::install(&mut q, &qb, 1);
    q.enter_loading(1);
    prepare_loading(&mut q, 1, &labels("A", "B"));
    assert_eq!(common::settle_text(&mut q), Ok(true));
    assert_eq!(drawn, loading_frame(&mut q, &qmenu));
}

#[test]
fn loading_to_attempt_reuse_after_refit() {
    let dir = step_skin();
    let mut r = offscreen(1_920, 1_080);
    let (b, c) = counted(&r, dir.path());
    let token = stage(&mut r, &b, &labels("A", "B"), 1);
    r.commit(token).unwrap();
    r.enter_loading(1);
    prepare_loading(&mut r, 1, &labels("C", "D"));
    let refit = r.text_report().counts;
    assert!(refit.rounds > 1, "{refit:?}");
    assert_eq!(refit.placements, 2);
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let (layouts, rasters) = (
        c.layouts.load(Ordering::SeqCst),
        c.rasters.load(Ordering::SeqCst),
    );

    let token = stage(&mut r, &b, &labels("C", "D"), 2);
    let counts = r.text_report().counts;
    assert_eq!(
        (counts.rounds, counts.hits, counts.placements),
        (1, 2, 0),
        "{counts:?}"
    );
    assert_eq!(c.layouts.load(Ordering::SeqCst), layouts);
    assert_eq!(c.rasters.load(Ordering::SeqCst), rasters);
    r.commit(token).unwrap();
    assert!(lit(&frame(&mut r)).is_some());
}

#[test]
fn cleared_loading_slots_release_their_lines() {
    let dir = step_skin();
    let mut r = offscreen(1_920, 1_080);
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    common::install(&mut r, &b, 1);
    r.enter_loading(1);
    prepare_loading(&mut r, 1, &labels("A", "B"));
    assert_eq!(common::settle_text(&mut r), Ok(true));
    r.clear_loading_text(TextSlots::field(skin_model::TextField::Title));
    stage(&mut r, &b, &labels("C", "D"), 2);
    let counts = r.text_report().counts;
    assert_eq!(counts.evictions, 1, "{counts:?}");
    assert!(r.memory().text_cache > 0);

    let installation = r.installation(skin_model::ScreenKind::Play).unwrap();
    r.restore(skin_model::ScreenKind::Play, &installation)
        .unwrap();
    assert_eq!(r.memory().text_cache, 0);
}

#[test]
fn replaced_loading_slots_release_their_lines() {
    let dir = step_skin();
    let mut r = offscreen(1_920, 1_080);
    let menu = MenuText::new(&r);
    let (b, c) = counted(&r, dir.path());
    common::install(&mut r, &b, 1);
    r.enter_loading(1);
    prepare_loading(&mut r, 1, &labels("A", "B"));
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let title = TextSlots::field(skin_model::TextField::Title);
    r.prepare_loading_text(1, 2, title, &labels("C", "B"));
    assert_eq!(r.text_report().counts.evictions, 0);
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let drawn = loading_frame(&mut r, &menu);
    assert!(lit(&drawn).is_some());

    stage(&mut r, &b, &labels("D", "E"), 2);
    let counts = r.text_report().counts;
    assert_eq!(counts.evictions, 1, "{counts:?}");
    assert_eq!(loading_frame(&mut r, &menu), drawn);
    let layouts = c.layouts.load(Ordering::SeqCst);
    prepare_loading(&mut r, 3, &labels("C", "B"));
    let counts = r.text_report().counts;
    assert_eq!((counts.hits, counts.placements), (2, 0), "{counts:?}");
    assert_eq!(c.layouts.load(Ordering::SeqCst), layouts);
}

fn step_to_staged(r: &mut Renderer) -> (render::PreparedToken, Vec<render::TextDone>) {
    let mut texts = Vec::new();
    for _ in 0..1_000 {
        let up = r.upload_boundary();
        texts.extend(up.text);
        if let Some(render::StagingEnd::Ready(t)) = up.staged {
            return (t, texts);
        }
        if r.upload_state() == render::UploadState::InFlight {
            r.wait_step(Duration::from_secs(10)).unwrap();
        }
    }
    panic!("never staged");
}

#[test]
fn an_attempt_text_is_written_in_the_uploaders_steps() {
    let dir = title_skin();
    let mut r = offscreen(1_920, 1_080);
    let (b, counting) = counted(&r, dir.path());
    let chart = chart();
    let ctx = context(&GAUGES, false);
    let text = labels("AB", "");
    let a = AttemptInput {
        chart: &chart,
        context: &ctx,
        text: &text,
        target: r.target(),
    };
    assert_eq!(r.stage_stepped(&b, &a, 1).unwrap(), None);
    let asked = std::time::Instant::now();
    while r.creating() {
        assert!(
            asked.elapsed() < std::time::Duration::from_secs(10),
            "never resident"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
        assert_eq!(r.stage_stepped(&b, &a, 1).unwrap(), None);
    }
    assert_eq!(
        counting.rasters.load(Ordering::SeqCst),
        0,
        "rasterized in the staging's call"
    );
    let (token, _) = step_to_staged(&mut r);
    assert!(counting.rasters.load(Ordering::SeqCst) > 0);
    r.commit(token).unwrap();
    let stepped = frame(&mut r);
    let mut q = offscreen(1_920, 1_080);
    let qb = outline_support::bundle_in(&q, dir.path(), &default_font());
    let token = stage(&mut q, &qb, &labels("AB", ""), 1);
    q.commit(token).unwrap();
    assert_eq!(stepped, frame(&mut q));
}

#[test]
fn a_shared_cache_staging_leaves_the_loading_text_to_the_steps() {
    let dir = step_skin();
    let mut r = offscreen(1_920, 1_080);
    let b = outline_support::bundle_in(&r, dir.path(), &default_font());
    let token = stage(&mut r, &b, &labels("A", "B"), 1);
    r.commit(token).unwrap();
    r.enter_loading(1);
    prepare_loading(&mut r, 1, &labels("E", "F"));
    assert_eq!(r.loading_text_in_hand(), Some((1, 1)));
    let chart = chart();
    let ctx = context(&GAUGES, false);
    let text = labels("C", "D");
    let a = AttemptInput {
        chart: &chart,
        context: &ctx,
        text: &text,
        target: r.target(),
    };
    assert_eq!(r.stage_stepped(&b, &a, 2).unwrap(), None);
    assert_eq!(
        r.loading_text_in_hand(),
        Some((1, 1)),
        "drained in the staging's call"
    );
    let (_, texts) = step_to_staged(&mut r);
    assert_eq!(texts.len(), 1, "the loading text's end");
    assert!(texts[0].result.is_ok(), "{:?}", texts[0].result);
}
