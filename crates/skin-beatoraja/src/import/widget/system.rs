use skin_model::Source;
use skin_model::chart_image::ChartImage;

use super::super::asset::SYSTEM_SIZE;
use super::super::policy::Role;
use super::super::report::{NoteKind, Object};
use super::super::track::Stretch;
use super::super::{Common, Cx, Dst, TimerWhy};
use super::Painted;
use super::image_choice::Lowered;
use crate::error::ImportError;

fn color(id: i32) -> Option<[u8; 4]> {
    match id {
        110 => Some([0, 0, 0, 255]),
        111 => Some([255, 255, 255, 255]),
        _ => None,
    }
}

impl Cx<'_> {
    pub(in super::super) fn system(&mut self, dst: Dst, n: i32) -> Result<(), ImportError> {
        use skin_model::ScreenKind;
        let at = dst.span;
        let chart = match (n, self.kind) {
            (-100, ScreenKind::Play | ScreenKind::Result | ScreenKind::Selection) => {
                Some(ChartImage::Stage)
            }
            (-101, ScreenKind::Play | ScreenKind::Result) => Some(ChartImage::Back),
            (-102, ScreenKind::Selection) => Some(ChartImage::Banner),
            _ => None,
        };
        if let Some(which) = chart
            && !dst.failure
        {
            return self.chart_image(dst, which);
        }
        let Some(color) = n.checked_neg().and_then(color) else {
            let why = NoteKind::Unsupported {
                object: Object::System,
            };
            return self.drop_el(Role::Decorative.or_failure(dst.failure), at, why);
        };
        let (charged, lowered) = self.lowered(&dst)?;
        let role = lowered.role(dst.failure);
        if lowered == Lowered::Paint {
            return self.cover_paint_with(dst, role, None, |cx, c| {
                cx.paint_rects(
                    c,
                    |cx| {
                        let r = cx.solid_cover_rect(c)?;
                        Ok(cx.add_system(c, color)?.map(|i| (i, r)))
                    },
                    |cx| cx.system_rects(c, color),
                )
            });
        }
        if Stretch::of(dst.stretch) == Stretch::Trimmed {
            return self.drop_el(role, at, NoteKind::Stretch(dst.stretch));
        }
        let Some(c) =
            self.turning_image_common(&dst, charged, (super::image_choice::Lowered::Image, role))?
        else {
            return Ok(());
        };
        let Some((image, rects, native)) = self.system_rects(&c, color)? else {
            return Ok(());
        };
        let t = self.model_track(&c, &rects)?;
        self.push_native(c, Source::Image(image), t, native)
    }

    fn chart_image(&mut self, dst: Dst, which: ChartImage) -> Result<(), ImportError> {
        let at = dst.span;
        let (charged, lowered) = self.lowered(&dst)?;
        let role = super::super::policy::Role::Decorative;
        if lowered == Lowered::Paint {
            return self.drop_el(
                role,
                at,
                NoteKind::Unsupported {
                    object: Object::System,
                },
            );
        }
        let Some(stretch) = Stretch::of(dst.stretch).chart() else {
            return self.drop_el(role, at, NoteKind::Stretch(dst.stretch));
        };
        let Some(c) = self.turning_image_common(&dst, charged, (Lowered::Image, role))? else {
            return Ok(());
        };
        if self.untimed_refused(&c) {
            return self.drop_el(c.role, at, NoteKind::Timer(TimerWhy::Untimed));
        }
        let mut rects = Vec::with_capacity(c.track.keys.len());
        for k in &c.track.keys {
            let r = self.key_rect(&c, k)?;
            rects.push(
                r.model_from(self.flip)
                    .ok_or_else(|| self.range(at, "dst"))?,
            );
        }
        let t = self.model_track(&c, &rects)?;
        let filter = c.filter;
        self.push_native(
            c,
            Source::ChartImage {
                which,
                filter,
                stretch,
            },
            t,
            None,
        )
    }

    pub(in super::super) fn movie_source(
        &mut self,
        s: &super::SrcImage,
        at: super::super::Span,
    ) -> Result<Option<Result<u8, NoteKind>>, ImportError> {
        let Some(source) = self.source_rec(s.src.as_deref())? else {
            return Ok(None);
        };
        let Some(path) = self.source_path(source)? else {
            return Ok(None);
        };
        Ok(match self.resolve_path(&path, at)? {
            super::super::prepare::Resolved::Movie(Some(name)) => {
                Some(self.assets.add_movie(&name).map_err(|why| match why {
                    skin_model::movie::MovieRefusal::Missing(_) => NoteKind::MissingAsset,
                    skin_model::movie::MovieRefusal::OverCap => NoteKind::OverCap {
                        cap: "two movies a screen",
                    },
                }))
            }
            super::super::prepare::Resolved::Movie(None) => Some(Err(NoteKind::UnsupportedField {
                field: "source glob",
            })),
            _ => None,
        })
    }

    pub(in super::super) fn movie(
        &mut self,
        dst: Dst,
        slot: u8,
        charged: bool,
        role: super::super::policy::Role,
    ) -> Result<(), ImportError> {
        let at = dst.span;
        let stretch = skin_model::bga::BgaStretch::of(dst.stretch).unwrap_or(
            skin_model::bga::BgaStretch::Whole(skin_model::chart_image::ChartStretch::Fill),
        );
        let Some(c) = self.turning_image_common(&dst, charged, (Lowered::Image, role))? else {
            return Ok(());
        };
        let mut rects = Vec::with_capacity(c.track.keys.len());
        for k in &c.track.keys {
            let r = self.key_rect(&c, k)?;
            rects.push(
                r.model_from(self.flip)
                    .ok_or_else(|| self.range(at, "dst"))?,
            );
        }
        let t = self.model_track(&c, &rects)?;
        self.push_native(c, Source::Movie { slot, stretch }, t, None)
    }

    pub(in super::super) fn bga(&mut self, dst: Dst) -> Result<(), ImportError> {
        let at = dst.span;
        let (charged, lowered) = self.lowered(&dst)?;
        let role = super::super::policy::Role::Decorative;
        if lowered == Lowered::Paint {
            return self.drop_el(
                role,
                at,
                NoteKind::Unsupported {
                    object: Object::Bga,
                },
            );
        }
        let stretch = skin_model::bga::BgaStretch::of(dst.stretch).unwrap_or(
            skin_model::bga::BgaStretch::Whole(match self.config.bga.expand {
                super::super::BgaExpand::Full => skin_model::chart_image::ChartStretch::Fill,
                super::super::BgaExpand::KeepAspect => skin_model::chart_image::ChartStretch::Inner,
                super::super::BgaExpand::Off => skin_model::chart_image::ChartStretch::NoExpanding,
            }),
        );
        let Some(c) = self.turning_image_common(&dst, charged, (Lowered::Image, role))? else {
            return Ok(());
        };
        if self.untimed_refused(&c) {
            return self.drop_el(c.role, at, NoteKind::Timer(TimerWhy::Untimed));
        }
        let mut rects = Vec::with_capacity(c.track.keys.len());
        for k in &c.track.keys {
            let r = self.key_rect(&c, k)?;
            rects.push(
                r.model_from(self.flip)
                    .ok_or_else(|| self.range(at, "dst"))?,
            );
        }
        let t = self.model_track(&c, &rects)?;
        self.push_native(c, Source::Bga { stretch }, t, None)
    }

    fn system_rects(&mut self, c: &Common, color: [u8; 4]) -> Result<Option<Painted>, ImportError> {
        let Some(image) = self.add_system(c, color)? else {
            return Ok(None);
        };
        self.baked_image(c, image, SYSTEM_SIZE)
    }

    fn add_system(&mut self, c: &Common, color: [u8; 4]) -> Result<Option<u32>, ImportError> {
        let at = c.span;
        if self.untimed_refused(c) {
            self.drop_el(c.role, at, NoteKind::Timer(TimerWhy::Untimed))?;
            return Ok(None);
        }
        if let Some(i) = self.assets.system(color, c.filter) {
            return Ok(Some(i));
        }
        self.budget.image(1).map_err(|l| self.limit(at, l))?;
        #[cfg(test)]
        super::super::trace(super::super::Event::Charge);
        let i = self
            .assets
            .add_system(color, c.filter)
            .map_err(|l| self.limit(at, l))?;
        Ok(Some(i))
    }
}
