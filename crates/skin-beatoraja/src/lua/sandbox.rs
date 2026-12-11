use std::sync::Arc;

use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, Lua, LuaOptions, MultiValue, StdLib, Table, Value, VmState};

use super::limits::{INSTRUCTION_STEP, MAX_LUA_MEMORY};
use super::{LuaLimit, LuaWhy, Pass, loader};

pub(super) const XPCALL: &str = "tapestry.xpcall";
pub(super) const PACKED: &str = "tapestry.packed";
pub(super) const HANDLER: &str = "tapestry.handler";
const SHIM: &str = "tapestry.shim";

pub(super) const TAG_IDS: &str = "tapestry.tag_ids";
pub(super) const TAG_READERS: &str = "tapestry.tag_readers";
pub(super) const TAGGER: &str = "tapestry.tagger";

pub(super) const LIB_IDS: &str = "tapestry.lib_ids";

pub(crate) const LIBS: [&str; 34] = [
    "assert",
    "dofile",
    "error",
    "getmetatable",
    "ipairs",
    "next",
    "pairs",
    "pcall",
    "require",
    "select",
    "setmetatable",
    "tonumber",
    "tostring",
    "type",
    "xpcall",
    "math.abs",
    "math.ceil",
    "math.floor",
    "math.max",
    "math.min",
    "string.byte",
    "string.char",
    "string.find",
    "string.format",
    "string.gsub",
    "string.len",
    "string.lower",
    "string.match",
    "string.sub",
    "string.upper",
    "table.concat",
    "table.insert",
    "table.remove",
    "table.sort",
];

const TAG: &str = "local ids, readers, marks, ms, rawequal = ...\n\
return function(id, f, r, m)\n\
if m then local v = marks[id] marks[id] = (v == nil or v) and rawequal(f, ms) return f end\n\
ids[f] = id readers[f] = r return f end";

pub(super) const TAG_MARKS: &str = "tapestry.tag_marks";

pub(super) const FAULT: &str = "the import was refused";

/// mlua wraps a Rust error from a host function with a traceback outside the
/// VM's memory limit.
const SHIMS: &str = r##"
local error, fault = ...
local function check(ok, ...)
  if not ok then
    error(fault, 0)
  end
  return ...
end
-- A face passes its host function a fixed number of arguments, extras
-- dropped here: mlua converts every argument before the host function
-- runs, and a failure there would be an error the host never sees.
return function(raw, arity)
  if arity == 0 then
    return function()
      return check(raw())
    end
  end
  return function(a)
    return check(raw(a))
  end
end
"##;

const STEPS_AFTER_FAULT: u32 = 1_000;

const BASE: [&str; 7] = [
    "assert",
    "getmetatable",
    "next",
    "pairs",
    "tostring",
    "type",
    "_VERSION",
];

const PROTECTED: &str = r##"
local xpcall_native, settle, select, unpack, note, error, fault = ...
-- The protected function's results come back as one table: the native
-- xpcall pushes its status after the results without making room, so it
-- is given one result at a time only.
local function pack(...)
  return { n = select("#", ...), ... }
end
local function packed(f, ...)
  return pack(f(...))
end
local function finish(seen, ok, r)
  if ok then
    if not settle(seen[1], true, nil, r.n) then
      error(fault, 0)
    end
    return true, unpack(r, 1, r.n)
  end
  if not settle(seen[1], false, r) then
    error(fault, 0)
  end
  return false, r
end
-- Each handler charges the error it is given (`note`), and completes
-- with the fault's marker once a fault is recorded: after a fault Lua
-- runs the handler inside the instruction hook, with hooks off, so the
-- skin's handler never runs then.
local function pcall(f, ...)
  local seen = {false}
  return finish(seen, xpcall_native(packed, function(e)
    if not note(e) then
      return fault
    end
    seen[1] = true
    return e
  end, f, ...))
end
local function xpcall(f, msgh, ...)
  local seen = {false}
  return finish(seen, xpcall_native(packed, function(e)
    if not note(e) then
      return fault
    end
    local r = msgh(e)
    seen[1] = true
    return r
  end, f, ...))
end
return pcall, xpcall, packed
"##;

pub(super) const MAX_RESULTS: i64 = 16;

pub(super) const TOO_MANY: &str = "protected call results";

/// Lua's message for an allocation failure (`lstate.c`, `MEMERRMSG`).
const MEMORY_ERROR: &str = "not enough memory";

pub(super) fn host_raw<F, R>(lua: &Lua, pass: &Arc<Pass>, f: F) -> mlua::Result<Function>
where
    F: Fn(&Lua, &Pass, MultiValue) -> mlua::Result<R> + Send + 'static,
    R: mlua::IntoLuaMulti,
{
    let pass = Arc::clone(pass);
    lua.create_function(move |lua, args: MultiValue| -> mlua::Result<MultiValue> {
        #[cfg(feature = "dev-tools")]
        super::vm_hooks::host_call();
        let r = pass
            .ledger
            .host_call(lua)
            .and_then(|()| f(lua, &pass, args))
            .and_then(|v| v.into_lua_multi(lua));
        match r {
            Ok(mut v) => {
                v.push_front(Value::Boolean(true));
                Ok(v)
            }
            Err(e) => {
                if !pass.ledger.faulted() {
                    let why = match e {
                        mlua::Error::MemoryError(_) => LuaWhy::Limit(LuaLimit::Memory),
                        _ => LuaWhy::Error,
                    };
                    let _ = pass.ledger.fail_lua(lua, why);
                }
                Ok(MultiValue::from_iter([Value::Boolean(false)]))
            }
        }
    })
}

const ABSENT: &str = "tapestry.absent";
const DOFILE_FACE: &str = "tapestry.dofile_face";

const DOFILE: &str = r##"
local error, fault, absent, select, rawequal = ...
local function settle(ok, ...)
  if not ok then
    error(fault, 0)
  end
  if select("#", ...) > 0 and rawequal((...), absent) then
    error((select(2, ...)), 0)
  end
  return ...
end
return function(raw)
  return function(a)
    return settle(raw(a))
  end
end
"##;

pub(super) fn dofile_face<F>(lua: &Lua, pass: &Arc<Pass>, f: F) -> mlua::Result<Function>
where
    F: Fn(&Lua, &Pass, MultiValue) -> mlua::Result<loader::Loaded> + Send + 'static,
{
    let raw = host_raw(lua, pass, move |lua, pass, args| {
        match f(lua, pass, args)? {
            loader::Loaded::Found(v) => Ok(v),
            loader::Loaded::Absent(message) => {
                let marker: Table = lua.named_registry_value(ABSENT)?;
                Ok(MultiValue::from_iter([
                    Value::Table(marker),
                    Value::String(message),
                ]))
            }
        }
    })?;
    let face: Function = lua.named_registry_value(DOFILE_FACE)?;
    face.call(raw)
}

pub(super) fn host<F, R>(lua: &Lua, pass: &Arc<Pass>, arity: u8, f: F) -> mlua::Result<Function>
where
    F: Fn(&Lua, &Pass, MultiValue) -> mlua::Result<R> + Send + 'static,
    R: mlua::IntoLuaMulti,
{
    debug_assert!(arity <= 1, "a face passes at most one argument");
    let shim: Function = lua.named_registry_value(SHIM)?;
    shim.call((host_raw(lua, pass, f)?, arity))
}

fn lib_ids(lua: &Lua, env: &Table) -> mlua::Result<Table> {
    let ids = lua.create_table()?;
    for (i, name) in (0_i64..).zip(LIBS) {
        let f = match name.split_once('.') {
            Some((lib, member)) => match env.raw_get::<Value>(lib)? {
                Value::Table(t) => t.raw_get::<Value>(member)?,
                _ => Value::Nil,
            },
            None => env.raw_get::<Value>(name)?,
        };
        if let Value::Function(f) = f {
            ids.raw_set(f, i)?;
        }
    }
    Ok(ids)
}

pub(super) fn vm(pass: &Arc<Pass>) -> mlua::Result<Lua> {
    let lua = Lua::new_with(
        StdLib::STRING | StdLib::TABLE | StdLib::MATH,
        LuaOptions::new().catch_rust_panics(false),
    )?;
    lua.set_memory_limit(MAX_LUA_MEMORY)?;
    #[cfg(test)]
    lua.set_app_data(super::tests::Live::new());
    let hook = Arc::clone(pass);
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(INSTRUCTION_STEP),
        move |lua, _| {
            #[cfg(feature = "dev-tools")]
            super::vm_hooks::step();
            if hook.ledger.faulted() && hook.ledger.step_after_fault(STEPS_AFTER_FAULT) {
                return Ok(VmState::Continue);
            }
            hook.ledger.step(lua)?;
            Ok(VmState::Continue)
        },
    )?;
    let base = lua.globals();
    let error: Function = base.raw_get("error")?;
    let shim: Function = lua
        .load(SHIMS)
        .set_name("=sandbox")
        .set_mode(ChunkMode::Text)
        .call((error.clone(), FAULT))?;
    lua.set_named_registry_value(SHIM, shim)?;
    let absent = lua.create_table()?;
    lua.set_named_registry_value(ABSENT, absent.clone())?;
    let dofile_face: Function = lua
        .load(DOFILE)
        .set_name("=sandbox")
        .set_mode(ChunkMode::Text)
        .call((
            error.clone(),
            FAULT,
            absent,
            base.raw_get::<Function>("select")?,
            base.raw_get::<Function>("rawequal")?,
        ))?;
    lua.set_named_registry_value(DOFILE_FACE, dofile_face)?;
    let env = lua.create_table()?;
    for name in BASE {
        env.raw_set(name, base.raw_get::<Value>(name)?)?;
    }
    super::library::install(&lua, pass, &env, &base)?;

    let xpcall: Function = base.raw_get("xpcall")?;
    lua.set_named_registry_value(XPCALL, xpcall.clone())?;
    let settle = host_raw(&lua, pass, |lua, pass, args| {
        pass.ledger.update(|c| c.protected_calls += 1);
        pass.ledger.check(lua)?;
        let seen = args.front().is_some_and(|v| v.as_boolean() == Some(true));
        let ok = args.get(1).is_some_and(|v| v.as_boolean() == Some(true));
        // `unpack` gives them back within the free stack slots of a
        // native call, so it never grows the stack.
        if ok
            && args
                .get(3)
                .and_then(Value::as_integer)
                .is_none_or(|n| n > MAX_RESULTS)
        {
            return Err(pass.ledger.fail_lua(lua, LuaWhy::Library { op: TOO_MANY }));
        }
        if !ok && !seen {
            let memory = match args.get(2) {
                Some(Value::String(s)) => s.as_bytes().as_ref() == MEMORY_ERROR.as_bytes(),
                _ => false,
            };
            let limit = if memory {
                LuaLimit::Memory
            } else {
                LuaLimit::Handler
            };
            return Err(pass.ledger.fail_lua(lua, LuaWhy::Limit(limit)));
        }
        Ok(())
    })?;
    let (pcall, xpcall_wrapped, packed): (Function, Function, Function) = lua
        .load(PROTECTED)
        .set_name("=sandbox")
        .set_mode(ChunkMode::Text)
        .call((
            xpcall,
            settle,
            base.raw_get::<Function>("select")?,
            base.raw_get::<Table>("table")?
                .raw_get::<Function>("unpack")?,
            host_raw(&lua, pass, |lua, pass, args| {
                pass.ledger.check(lua)?;
                if let Some(Value::String(s)) = args.front() {
                    let n = u64::try_from(s.as_bytes().len()).unwrap_or(u64::MAX);
                    pass.ledger.native(lua, n)?;
                }
                Ok(())
            })?,
            error,
            FAULT,
        ))?;
    lua.set_named_registry_value(PACKED, packed)?;
    env.raw_set("pcall", pcall)?;
    env.raw_set("xpcall", xpcall_wrapped)?;

    let mark = host_raw(&lua, pass, |lua, pass, _| {
        pass.handled(super::ledger::running(lua));
        Ok(())
    })?;
    let handler: Function = lua
        .load("local mark, fault = ... return function(e) if not mark() then return fault end return e end")
        .set_name("=sandbox")
        .set_mode(ChunkMode::Text)
        .call((mark, FAULT))?;
    lua.set_named_registry_value(HANDLER, handler)?;

    super::host::install(&lua, pass)?;
    if let Some(bridge) = &pass.bridge {
        super::config::install(&lua, pass, &env, bridge)?;
        // The tags, weak in their keys so that a closure's tag ends with
        // it: an address is never read as another closure's.
        let weak = lua.create_table()?;
        weak.raw_set("__mode", "k")?;
        let ids = lua.create_table()?;
        ids.set_metatable(Some(weak.clone()))?;
        let readers = lua.create_table()?;
        readers.set_metatable(Some(weak))?;
        let marks = lua.create_table()?;
        let ms = super::host::module(&lua, b"main_state")?;
        let rawequal: Function = lua.globals().raw_get("rawequal")?;
        let tagger: Function = lua
            .load(TAG)
            .set_name("=sandbox")
            .set_mode(ChunkMode::Text)
            .call((ids.clone(), readers.clone(), marks.clone(), ms, rawequal))?;
        lua.set_named_registry_value(TAG_MARKS, marks)?;
        lua.set_named_registry_value(TAG_IDS, ids)?;
        lua.set_named_registry_value(TAG_READERS, readers)?;
        lua.set_named_registry_value(TAGGER, tagger)?;
    }
    #[cfg(test)]
    super::tests::install_continued(&lua, &env)?;
    env.raw_set("require", loader::require(&lua, pass)?)?;
    env.raw_set("dofile", loader::dofile(&lua, pass)?)?;
    if pass.bridge.is_some() {
        lua.set_named_registry_value(LIB_IDS, lib_ids(&lua, &env)?)?;
    }
    env.raw_set("_G", env.clone())?;
    lua.set_globals(env)?;
    Ok(lua)
}
