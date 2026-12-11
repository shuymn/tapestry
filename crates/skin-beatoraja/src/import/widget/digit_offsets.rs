//! The source draws cell `j` of a `D`-cell strip with row `j` added to its rect
//! after its layout, in window pixels and y up, unscaled by the destination
//! (`skin/SkinNumber.java:196-205`, the rows copied by
//! `JsonSkinObjectLoader.java:127-136, 157-166`); a combo gets the same rows
//! (`JsonPlaySkinObjectLoader.java:258-276`).

use skin_model::DigitOffset;

use super::super::Cx;
use super::super::geom::coords;
use super::super::report::Span;
use crate::error::ImportError;
use crate::resolve::digit_offsets::RawDigitOffset;

fn lower(r: &RawDigitOffset) -> Option<DigitOffset> {
    let [x, y, w, h] = r.xywh.map(i128::from);
    let [dx, dy, dw, dh] = coords([x, -y - h, w, h])?;
    Some(DigitOffset { dx, dy, dw, dh })
}

fn zero(r: &RawDigitOffset) -> bool {
    r.xywh == [0; 4]
}

impl Cx<'_> {
    fn retained_rows(&self, rec: u32, extra: i32, cells: i32) -> &[RawDigitOffset] {
        let rows = self.tables.digit_offsets.of(rec);
        let from = usize::try_from(extra).unwrap_or(usize::MAX).min(rows.len());
        let to = usize::try_from(extra.saturating_add(cells))
            .unwrap_or(usize::MAX)
            .min(rows.len());
        rows.get(from..to).unwrap_or_default()
    }

    pub(super) fn digit_rows_keep_aspect(
        &self,
        rec: u32,
        extra: i32,
        cells: i32,
        [iw, ih]: [u32; 2],
    ) -> bool {
        self.retained_rows(rec, extra, cells).iter().all(|r| {
            let [_, _, w, h] = r.xywh.map(i64::from);
            w * i64::from(ih) == h * i64::from(iw)
        })
    }

    pub(super) fn digit_offsets(
        &mut self,
        at: Span,
        rec: u32,
        extra: i32,
        cells: i32,
    ) -> Result<Vec<DigitOffset>, ImportError> {
        let rows = self.retained_rows(rec, extra, cells);
        let n = rows.iter().rposition(|r| !zero(r)).map_or(0, |i| i + 1);
        if let Some(bad) = rows.iter().take(n).find(|r| lower(r).is_none()) {
            return Err(ImportError::Range {
                at: self.def.loc(bad.node),
                field: "offset",
            });
        }
        self.budget
            .digit_offsets(n)
            .map_err(|l| self.limit(at, l))?;
        let rows = self.retained_rows(rec, extra, cells);
        let mut out = Vec::with_capacity(n);
        out.extend(rows.iter().take(n).filter_map(lower));
        Ok(out)
    }
}
