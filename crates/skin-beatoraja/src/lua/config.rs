//! The configured pass's `skin_config`: the user's settings as the
//! header declares them, the names the pinned source exports
//! (`SkinLuaAccessor.java:926-987` at `0.8.9`).
//!
//! - `file_path[name]`: the name of the candidate the file choice `name`
//!   uses, the file's or folder's name within the choice's folder, as the
//!   source's configuration holds it (`SkinConfigurationView.java:392`);
//!   absent with no candidate.

use std::collections::BTreeMap;
use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};
use skin_model::MAX_PATH_BYTES;

use super::{Pass, host};
use crate::header::Header;
use crate::import::asset::{Choices, Path};
use crate::import::{Config, OffsetValue};

pub(crate) struct Bridge {
    options: Vec<(String, i32)>,
    enabled: Vec<i32>,
    files: Vec<(String, String)>,
    offsets: Vec<(String, OffsetValue)>,
    offset_ids: BTreeMap<i32, OffsetValue>,
    choices: Choices,
    pub(crate) bga: crate::import::Bga,
}

impl Bridge {
    pub(crate) fn new(header: &Header, config: &Config) -> Self {
        let selected = || {
            header
                .options
                .iter()
                .zip(config.options.iter().chain(std::iter::repeat(&None)))
        };
        let enabled = selected().filter_map(|(_, &sel)| sel).collect();
        let options = selected()
            .filter_map(|(o, &sel)| Some((o.name.clone()?, sel?)))
            .collect();
        let mut picks = Vec::with_capacity(header.files.len());
        let choices = Choices::new(header, config, &mut picks);
        let files = header
            .files
            .iter()
            .zip(&picks)
            .filter_map(|(f, pick)| {
                f.path.as_ref()?;
                let chosen = f.candidates.get(usize::from(pick.candidate?))?;
                Some((f.name.clone()?, chosen.clone()))
            })
            .collect();
        let configured = |id: i32| config.offsets.get(&id).copied().unwrap_or_default();
        let offsets = header
            .offsets
            .iter()
            .filter_map(|o| Some((o.name.clone()?, configured(o.id))))
            .collect();
        let offset_ids = header
            .offsets
            .iter()
            .map(|o| (o.id, configured(o.id)))
            .collect();
        Self {
            options,
            enabled,
            files,
            offsets,
            offset_ids,
            choices,
            bga: config.bga,
        }
    }

    pub(crate) fn offset(&self, id: i32) -> OffsetValue {
        self.offset_ids.get(&id).copied().unwrap_or_default()
    }

    fn path(&self, path: &str) -> Option<String> {
        match self.choices.substitute(path) {
            Path::File(p) => Some(p),
            Path::Missing | Path::Glob => None,
        }
    }
}

pub(super) fn offset_table(lua: &Lua, v: OffsetValue) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(0, 6)?;
    for (k, n) in [
        ("x", v.x),
        ("y", v.y),
        ("w", v.w),
        ("h", v.h),
        ("r", v.r),
        ("a", v.a),
    ] {
        t.raw_set(k, n)?;
    }
    Ok(t)
}

pub(super) fn install(
    lua: &Lua,
    pass: &Arc<Pass>,
    env: &Table,
    bridge: &Bridge,
) -> mlua::Result<()> {
    let option = lua.create_table()?;
    let enabled = lua.create_table()?;
    for (name, op) in &bridge.options {
        option.raw_set(name.as_str(), *op)?;
    }
    for (i, op) in (1_i64..).zip(&bridge.enabled) {
        enabled.raw_set(i, *op)?;
    }
    let file_path = lua.create_table()?;
    for (name, path) in &bridge.files {
        file_path.raw_set(name.as_str(), path.as_str())?;
    }
    let offset = lua.create_table()?;
    for (name, v) in &bridge.offsets {
        offset.raw_set(name.as_str(), offset_table(lua, *v)?)?;
    }
    let native = host(lua, pass, 1, |lua, pass, args| {
        pass.import_only(lua)?;
        let path = match args.front() {
            Some(Value::String(p)) if p.as_bytes().len() <= MAX_PATH_BYTES => p
                .to_str()
                .ok()
                .and_then(|p| pass.bridge.as_ref().and_then(|b| b.path(&p))),
            _ => None,
        };
        match path {
            Some(s) if s.len() <= MAX_PATH_BYTES => Ok(Value::String(lua.create_string(s)?)),
            _ => Ok(Value::Nil),
        }
    })?;
    let wrap: Function = lua.named_registry_value(super::library::STRING_BRIDGE)?;
    let get_path: Function = wrap.call((native, "get_path"))?;
    let config = lua.create_table()?;
    config.raw_set("option", option)?;
    config.raw_set("enabled_options", enabled)?;
    config.raw_set("file_path", file_path)?;
    config.raw_set("offset", offset)?;
    config.raw_set("get_path", get_path)?;
    lua.set_named_registry_value(CONFIG, config.clone())?;
    env.raw_set("skin_config", config)
}

pub(super) const CONFIG: &str = "tapestry.skin_config";
