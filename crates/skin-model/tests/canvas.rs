use skin_model::{Canvas, Fit};

fn adapt(w: u32, h: u32) -> Canvas {
    Canvas::new([w, h], Fit::Adapt)
}

#[test]
fn size_scale_and_origin_follow_the_aspect() {
    let cases: [([u32; 2], [f32; 2], Option<f32>); 10] = [
        ([1920, 1080], [1920.0, 1080.0], Some(1.0)),
        ([3840, 2160], [1920.0, 1080.0], Some(2.0)),
        ([2560, 1440], [1920.0, 1080.0], Some((4.0_f64 / 3.0) as f32)),
        ([2560, 1080], [2560.0, 1080.0], Some(1.0)),
        ([3440, 1440], [2580.0, 1080.0], None),
        ([3840, 1080], [3840.0, 1080.0], None),
        ([1920, 1200], [1920.0, 1200.0], None),
        ([1440, 1080], [1920.0, 1440.0], Some(0.75)),
        ([1280, 1024], [1920.0, 1536.0], None),
        ([1366, 768], [1920.9375, 1080.0], None),
    ];
    for ([w, h], size, scale) in cases {
        let c = adapt(w, h);
        assert_eq!(c.size(), size, "{w}×{h}");
        assert_eq!(c.origin(), [0.0, 0.0], "{w}×{h}");
        if let Some(s) = scale {
            assert_eq!(c.scale(), s, "{w}×{h}");
        }
        assert_eq!(c.target(), [w, h]);
        assert_eq!(c.fit(), Fit::Adapt);
    }
    let c = adapt(1919, 1080);
    assert_eq!(c.size(), [1920.0, (1080.0_f64 * 1920.0 / 1919.0) as f32]);
    assert!(c.size()[1] > 1080.0);
}

#[test]
fn caps_hold_at_their_boundary() {
    let c = adapt(4320, 1080);
    assert_eq!(
        (c.size(), c.scale(), c.origin()),
        ([4320.0, 1080.0], 1.0, [0.0, 0.0])
    );
    let c = adapt(4321, 1080);
    assert_eq!(
        (c.size(), c.scale(), c.origin()),
        ([4320.0, 1080.0], 1.0, [0.5, 0.0])
    );
    let c = adapt(1080, 2160);
    assert_eq!((c.size(), c.origin()), ([1920.0, 3840.0], [0.0, 0.0]));
    let c = adapt(1080, 2161);
    assert_eq!(
        (c.size(), c.scale(), c.origin()),
        ([1920.0, 3840.0], 0.5625, [0.0, 0.5])
    );
    for zero in [[0, 0], [0, 1], [1, 0]] {
        let c = Canvas::new(zero, Fit::Adapt);
        let one = adapt(1, 1);
        assert_eq!(
            (c.size(), c.scale(), c.origin()),
            (one.size(), one.scale(), one.origin())
        );
        assert_eq!(c.size(), [1920.0, 1920.0]);
        assert_eq!(c.target(), zero);
    }
}

#[test]
fn fixed_fits_the_1080p_layout_with_bars() {
    let cases = [
        ([1920, 1080], [0.0, 0.0], 1.0),
        ([960, 540], [0.0, 0.0], 0.5),
        ([1280, 1024], [0.0, 152.0], 1280.0 / 1920.0),
        ([2560, 1080], [320.0, 0.0], 1.0),
    ];
    for (target, origin, scale) in cases {
        let c = Canvas::new(target, Fit::Fixed);
        assert_eq!(c.size(), [1920.0, 1080.0], "{target:?}");
        assert_eq!(c.origin(), origin, "{target:?}");
        assert_eq!(c.scale(), scale, "{target:?}");
    }
    assert_eq!(
        Canvas::new([1280, 1024], Fit::Fixed).scale() * 1080.0,
        720.0
    );
}
