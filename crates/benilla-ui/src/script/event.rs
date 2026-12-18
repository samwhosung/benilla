//! Handler firing: the FrameScript calling convention for events, ticks and show/hide. The
//! reference sets `this` (`0x872e64`) and `arg1..argN` (`0x8722dc`) around each handler's call
//! (`0x704f10`), restoring each after, and `pcall`s with no arguments; so does
//! [`invoke_with_globals`], which sets only the args it is given, so a script fired with none
//! leaves `arg1..argN` as found. `event` (`0x84b648`) is the walk's: set once before the first
//! listener and restored after the last (`0x703ea4`, `0x703f04`), by [`super::tick::fire_event_into`].
//! A handler's error reaches the Lua error handler at the raise, then returns to the caller, which
//! records it in [`super::Model::errors`].

use std::borrow::Cow;

use mlua::{Function, Lua, Table, Value};

use super::{Model, ScriptValue, REG_SCRIPTS};
use crate::script::object::frame_wrapper;

/// `UiScript::fire_event` for engine code that holds only the Lua context.
#[track_caller]
pub(super) fn fire_global(lua: &Lua, event: &str, args: &[ScriptValue]) {
    super::tick::fire_event_into(lua, event, args.to_vec());
}

/// Fire a frame's `OnEvent` with the given args; the walk has set `event`.
pub(super) fn fire_event_handler(lua: &Lua, id: u32, args: &[ScriptValue]) -> mlua::Result<()> {
    let extra: Vec<Value> = args
        .iter()
        .cloned()
        .map(|a| a.into_lua(lua))
        .collect::<mlua::Result<_>>()?;
    fire(lua, id, "OnEvent", extra)
}

/// Fire a frame's `OnUpdate` with `arg1 = elapsed`: [`fire`]'s walk and calling convention, run
/// every frame for every shown frame with the script, so over handles made once
/// ([`UpdateHandles`]) and with no list built for its one argument. A held host or an armed
/// profiler takes [`fire`] itself.
pub(super) fn fire_update_handler(lua: &Lua, id: u32, elapsed: f32) -> mlua::Result<()> {
    let arg1 = Value::Number(f64::from(elapsed));
    if super::host::holding(lua) || super::handler_prof::armed() {
        return fire(lua, id, "OnUpdate", vec![arg1]);
    }
    let (func, wrapper, handler) = {
        let hs = update_handles(lua)?;
        let func: Function = match hs.scripts.raw_get::<Value>(id)? {
            Value::Table(per) => match per.raw_get::<Value>(&hs.on_update)? {
                Value::Function(f) => f,
                _ => return Ok(()),
            },
            _ => return Ok(()),
        };
        let wrapper = match hs.wrappers.raw_get::<Value>(id)? {
            Value::Table(t) => Some(t),
            _ => None,
        };
        (func, wrapper, hs.handler.clone())
    };
    // A frame scripted before its first wrapper gets one here, as `fire` makes it.
    let wrapper = match wrapper {
        Some(t) => t,
        None => frame_wrapper(lua, id)?,
    };
    let globals = [("this", Value::Table(wrapper)), ("arg1", arg1)];
    super::origin::within(super::origin::Origin::Script, || {
        super::stdlib::with_capture(|| lua.call_with_globals(&func, &globals, handler.as_ref()))
    })
}

/// What every `OnUpdate` fire reads, as handles made on a state's first fire: the scripts and
/// wrappers registry tables and the error function, each set once when the state is built and
/// never replaced, and the script's name. Kept in the state's own host data, so a forked state
/// makes its own.
struct UpdateHandles {
    scripts: Table,
    wrappers: Table,
    on_update: mlua::String,
    handler: Option<Function>,
}

fn update_handles(lua: &Lua) -> mlua::Result<mlua::AppDataRef<'_, UpdateHandles>> {
    if let Some(hs) = lua.app_data_ref::<UpdateHandles>() {
        return Ok(hs);
    }
    lua.set_app_data(UpdateHandles {
        scripts: lua.named_registry_value(REG_SCRIPTS)?,
        wrappers: lua.named_registry_value(super::REG_WRAPPERS)?,
        on_update: lua.create_string("OnUpdate")?,
        handler: super::stdlib::error_function(lua),
    });
    Ok(lua.app_data_ref::<UpdateHandles>().expect("just set"))
}

/// Fire a handler that carries no `event` name (`OnEnter`, `OnClick`, `OnValueChanged`, ...), with
/// `extra` as its `arg1..argN`; a no-op when the frame has no such script.
pub(super) fn fire_widget_handler(
    lua: &Lua,
    id: u32,
    script: &str,
    extra: Vec<Value>,
) -> mlua::Result<()> {
    fire(lua, id, script, extra)
}

/// Drain [`Model::pending_size_changed`], queued by the resolve pass, and fire `OnSizeChanged` for
/// each, recording errors. It drains once: a size a handler changes fires on the next resolve, as
/// the reference's `ApplyRect` does, so a handler that grows its own frame cannot spin forever.
pub(super) fn fire_size_changes(lua: &Lua) {
    let pending = std::mem::take(
        &mut lua
            .app_data_mut::<Model>()
            .expect("model")
            .pending_size_changed,
    );
    for (id, w, h) in pending {
        fire_size_changed(lua, id, w, h);
    }
}

/// `OnSizeChanged(width, height)` on frame `id`, its error recorded.
pub(super) fn fire_size_changed(lua: &Lua, id: u32, w: f32, h: f32) {
    if let Err(e) = fire(
        lua,
        id,
        "OnSizeChanged",
        vec![Value::Number(f64::from(w)), Value::Number(f64::from(h))],
    ) {
        lua.app_data_mut::<Model>()
            .expect("model")
            .record_lua_error(&e);
    }
}

/// Whether a handler is bound under `script`, without firing it: the keyboard walk consumes on
/// the slot's presence (`0x76b7d0`). A failed lookup reads absent, so the gate never raises.
pub(super) fn has_widget_handler(lua: &Lua, id: u32, script: &str) -> bool {
    let Ok(scripts) = lua.named_registry_value::<Table>(REG_SCRIPTS) else {
        return false;
    };
    match scripts.get::<Value>(id) {
        Ok(Value::Table(per)) => matches!(per.get::<Value>(script), Ok(Value::Function(_))),
        _ => false,
    }
}

/// The one firing path: `extra` is the `arg1..argN`. Holds no model borrow across the call. An
/// engine step that cannot lend the host holds the handler for it ([`super::host::holding`]).
fn fire(lua: &Lua, id: u32, script: &str, extra: Vec<Value>) -> mlua::Result<()> {
    let scripts: Table = lua.named_registry_value(REG_SCRIPTS)?;
    let func: Function = match scripts.get::<Value>(id)? {
        Value::Table(per) => match per.get::<Value>(script)? {
            Value::Function(f) => f,
            _ => return Ok(()),
        },
        _ => return Ok(()),
    };
    if super::host::holding(lua) {
        let script = script.to_string();
        super::calls::hold(lua, super::calls::Held::Handler { id, script, extra });
        return Ok(());
    }

    let wrapper = frame_wrapper(lua, id)?;
    // The profiler's fire opens after `frame_wrapper`, where no model borrow is held, and closes
    // when the guard drops, unwinds included.
    let _fire =
        super::handler_prof::armed().then(|| super::handler_prof::Fire::open(lua, id, script));
    invoke_with_globals(lua, wrapper, &func, extra)
}

/// The `argN` global names, spelled out so the common arities allocate nothing.
const ARG_NAMES: [&str; 16] = [
    "arg1", "arg2", "arg3", "arg4", "arg5", "arg6", "arg7", "arg8", "arg9", "arg10", "arg11",
    "arg12", "arg13", "arg14", "arg15", "arg16",
];

/// The global name for arg `i`, 1-based like the globals.
fn arg_name(i: usize) -> Cow<'static, str> {
    match ARG_NAMES.get(i - 1) {
        Some(&name) => Cow::Borrowed(name),
        None => Cow::Owned(format!("arg{i}")),
    }
}

/// The calling convention, shared by [`fire`] and the loader's `OnLoad`: sets `this` and
/// `arg1..argN` and calls the handler with no arguments under the error function, as `0x705199`
/// calls `lua_pcall(0, 0, -2)` with `[0x8722c8]` pushed below it (`0x70516f`), so the Lua error
/// handler runs at the raise with the globals still set; they are restored after the call, even
/// on error, so nested fires are safe.
pub(crate) fn invoke_with_globals(
    lua: &Lua,
    wrapper: Table,
    func: &Function,
    extra: Vec<Value>,
) -> mlua::Result<()> {
    let mut globals: Vec<(&str, Value)> = Vec::with_capacity(2 + extra.len());
    globals.push(("this", Value::Table(wrapper)));
    let names: Vec<Cow<'static, str>> = (1..=extra.len()).map(arg_name).collect();
    for (name, v) in names.iter().zip(extra) {
        globals.push((name.as_ref(), v));
    }
    // A protected call; the globals are put back before its outcome returns.
    let handler = super::stdlib::error_function(lua);
    super::origin::within(super::origin::Origin::Script, || {
        super::stdlib::with_capture(|| lua.call_with_globals(func, &globals, handler.as_ref()))
    })
}
