//! The result importer (docs/stage3.md §3, Result; S10-09g): a result
//! skin's destinations through the result profile ([`profile`]), on the
//! common objects alone, as the source's result loader reads them
//! (`skin/json/JsonResultSkinObjectLoader.java`), and its essential parts.

pub(crate) mod profile;

use super::policy::{EssentialPart, Role};
use super::report::{NoteKind, Object};
use super::{Cx, Dst};
use crate::error::ImportError;

#[derive(Debug, Default)]
pub(crate) struct State {
    score: bool,
    status: bool,
}

pub(super) const STATUS_FIELD: &str = "result.cleared";

impl Cx<'_> {
    pub(super) fn result_destination(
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
            Object::Value => self.number(dst, rec),
            Object::Text => self.text(dst, rec),
            Object::JudgeGraph => self.judge_graph(dst, rec),
            Object::GaugeGraph => self.gauge_graph(dst, rec),
            Object::TimingDistribution => self.timing_graph(dst, rec),
            _ => self.drop_el(Role::Decorative, at, NoteKind::Unsupported { object }),
        };
        self.end_value_gate();
        r
    }

    pub(super) fn result_retained(&mut self, role: Role, tests_status: bool) {
        match role {
            Role::Essential(EssentialPart::ResultScore) => self.res.score = true,
            Role::Essential(EssentialPart::ResultStatus) => self.res.status = true,
            _ => {}
        }
        self.res.status |= tests_status;
    }

    pub(super) fn result_essentials(&self) -> Result<(), ImportError> {
        for (kept, part) in [
            (self.res.score, EssentialPart::ResultScore),
            (self.res.status, EssentialPart::ResultStatus),
        ] {
            if !kept {
                return Err(ImportError::Essential {
                    at: None,
                    part,
                    why: None,
                });
            }
        }
        Ok(())
    }
}

pub(crate) fn set_role(role: Role, base: Role) -> Role {
    if role == Role::Essential(EssentialPart::ResultScore) {
        base
    } else {
        role
    }
}

pub(crate) fn index_role(base: Role, id: i32) -> Role {
    if profile::status_index(id) {
        Role::Essential(EssentialPart::ResultStatus)
    } else {
        base
    }
}
