//! The decision importer (docs/stage3.md §3, Decision; S10-09f): a decision
//! skin's destinations through the decision profile ([`profile`]), on the
//! common objects alone, as the source's decision loader adds none of its own
//! (`skin/json/JsonDecideSkinObjectLoader.java`).

pub(crate) mod profile;

use super::policy::Role;
use super::report::{NoteKind, Object};
use super::{Cx, Dst};
use crate::error::ImportError;

impl Cx<'_> {
    pub(super) fn decision_destination(
        &mut self,
        dst: Dst,
        object: Object,
        rec: u32,
    ) -> Result<(), ImportError> {
        let at = dst.span;
        if object == Object::Image {
            let [src] = self.def.fields(rec, ["src"]);
            let src = self.opt_string(src, "src")?;
            if self.source_rec(src.as_deref())?.is_none() {
                self.ignored(at, NoteKind::UndefinedSource);
                return Ok(());
            }
        }
        let r = match object {
            Object::Image => self.image(dst, rec),
            Object::ImageSet => self.image_set(dst, rec),
            Object::Text => self.text(dst, rec),
            _ => self.drop_el(Role::Decorative, at, NoteKind::Unsupported { object }),
        };
        self.end_value_gate();
        r
    }
}
