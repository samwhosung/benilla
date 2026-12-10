//! The Region method map: the 19 names of the reference's `0x87c9b8` table, each one callable
//! that works on a Frame, a Texture or a FontString.
//!
//! Each widget class owns a flat method table whose lookup, on a miss, tail-calls its base's:
//!
//! ```text
//! Region      0x87c9b8 (19)  lookup 0x7a2ea0, the root
//! Frame       0x878ec0 (68)  lookup 0x778590 → 0x7a2ea0
//! Texture     0x87c128 (22)  lookup 0x79c620 → 0x7a2ea0
//! FontString  0x87c1d8 (32)  lookup 0x79ee20 → 0x7a2ea0
//! ```
//!
//! Frame re-registers none of the 19, so `WorldFrame.GetHeight` is the function
//! `someTexture:GetHeight()` resolves to (`0x7a2030`), and addons pull a method off one widget to
//! apply to another. Each name is one function that resolves the receiver and hands the call to
//! that kind's arm, as `0x7a2030` calls a vtable slot `CSimpleFontString` overrides; it goes into
//! every table the chain reaches, so `WorldFrame.GetHeight == someTexture.GetHeight` holds.
//!
//! Exactly the 19: `Show`, `Hide`, `SetAlpha` and the like are per class (`SetAlpha` is `0x774e90`
//! on Frame, `0x79b580` on Texture), so `WorldFrame.Show(someTexture)` fails, as in the reference.

use std::collections::HashMap;
use std::rc::Rc;

use mlua::{FromLuaMulti, IntoLuaMulti, Lua, MultiValue, Table, Value};

use super::object::decode_id;
use super::{
    Model, REGION_MAP_METHODS, REG_FONTSTRING_METHODS, REG_FRAME_METHODS, REG_REGION_METHODS,
    REG_TEXTURE_METHODS, REG_TITLE_METHODS,
};

/// Which side of the object model a wrapper's `T[0]` id names; ids share one counter
/// ([`Model::next_id`]), so a region id is never a frame's.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Side {
    Frame,
    Region,
}

/// `Err` for a table that holds no object; `Ok(None)` for an object that is no widget.
fn side_of(lua: &Lua, this: &Table) -> mlua::Result<Option<Side>> {
    let id = decode_id(this)?;
    let model = lua.app_data_ref::<Model>().expect("model app_data");
    Ok(if model.id_to_frame.contains_key(&id) {
        Some(Side::Frame)
    } else if model.id_to_region.contains_key(&id) {
        Some(Side::Region)
    } else {
        None
    })
}

/// One side's implementation of one of the 19, erased to the variadic ABI so dispatch is a plain
/// Rust call: a `Function::call` would re-enter Lua through a `lua_pcall` on the hottest verbs.
/// Built only by [`set_shared`], it converts arguments exactly as `create_function` does.
pub(super) type Arm = Rc<dyn Fn(&Lua, MultiValue) -> mlua::Result<MultiValue>>;

/// The arms the method-table installers register, held in `app_data` from [`open_arms`] until
/// [`install`] consumes them.
#[derive(Default)]
pub(super) struct Arms(HashMap<(Side, &'static str), Arm>);

/// Register one of the [`REGION_MAP_METHODS`] into its side's table and record its arm; [`install`]
/// fails if a name lacks either arm. The entry written here keeps the tables complete until
/// [`install`] replaces it, since the leaf tables are copied from the region table meanwhile.
pub(super) fn set_shared<A, R, F>(
    lua: &Lua,
    m: &Table,
    side: Side,
    name: &'static str,
    f: F,
) -> mlua::Result<()>
where
    A: FromLuaMulti + 'static,
    R: IntoLuaMulti + 'static,
    F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
{
    let arm: Arm =
        Rc::new(move |lua, args| f(lua, A::from_lua_multi(args, lua)?)?.into_lua_multi(lua));
    let entry = arm.clone();
    m.set(
        name,
        lua.create_function(move |lua, args: MultiValue| entry(lua, args))?,
    )?;
    lua.app_data_mut::<Arms>()
        .expect("Region-map arms — installed by `super::object::install`")
        .0
        .insert((side, name), arm);
    Ok(())
}

/// Open the arm collection, before either method table is built.
pub(super) fn open_arms(lua: &Lua) {
    lua.set_app_data(Arms::default());
}

/// Replace each of the 19 in every table the chain reaches with one function that dispatches on
/// the receiver. Runs after `region::install` and `install_frame_methods` have built the tables.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let frame: Table = lua.named_registry_value(REG_FRAME_METHODS)?;
    let region: Table = lua.named_registry_value(REG_REGION_METHODS)?;
    let leaves: Vec<Table> = [
        REG_TEXTURE_METHODS,
        REG_FONTSTRING_METHODS,
        REG_TITLE_METHODS,
    ]
    .into_iter()
    .map(|k| lua.named_registry_value::<Table>(k))
    .collect::<mlua::Result<_>>()?;

    let arms = lua
        .remove_app_data::<Arms>()
        .expect("Region-map arms — opened by `open_arms`");

    for name in REGION_MAP_METHODS {
        // The reference gives every widget all 19, so a missing arm fails here, not at an addon.
        let arm = |side: Side, which: &str| -> mlua::Result<Arm> {
            arms.0.get(&(side, name)).cloned().ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "Region map: the {which} side never registered {name} through `set_shared`"
                ))
            })
        };
        let on_frame = arm(Side::Frame, "FRAME")?;
        let on_region = arm(Side::Region, "REGION")?;
        let shared = match name {
            "GetName" => lua.create_app_function::<Model, _>("GetName", |model, vm, nargs| {
                let id = match Lua::receiver_of(vm, nargs) {
                    mlua::Receiver::NotTable => {
                        return Err(mlua::Error::runtime(super::object::ERR_NON_TABLE));
                    }
                    mlua::Receiver::NoObject => {
                        return Err(mlua::Error::runtime(super::object::ERR_NO_OBJECT));
                    }
                    mlua::Receiver::Object(p) => p as u32,
                };
                let name_opt = if let Some(&h) = model.id_to_frame.get(&id) {
                    model.arena.frame(h).and_then(|f| f.name.as_deref())
                } else if let Some(&rh) = model.id_to_region.get(&id) {
                    model.arena.region(rh).and_then(|r| r.name.as_deref())
                } else {
                    return Err(mlua::Error::runtime(super::object::ERR_WRONG_TYPE));
                };
                match name_opt {
                    Some(n) => {
                        let v = vm.str(n.as_bytes());
                        if vm.heap.take_oom() {
                            return Err(mlua::Error::MemoryError("not enough memory".into()));
                        }
                        vm.push(v);
                    }
                    None => vm.push(mlua::benilla_lua::Value::Nil),
                }
                Ok(1)
            })?,
            "GetObjectType" => {
                lua.create_app_function::<Model, _>("GetObjectType", |model, vm, nargs| {
                    let id = match Lua::receiver_of(vm, nargs) {
                        mlua::Receiver::NotTable => {
                            return Err(mlua::Error::runtime(super::object::ERR_NON_TABLE));
                        }
                        mlua::Receiver::NoObject => {
                            return Err(mlua::Error::runtime(super::object::ERR_NO_OBJECT));
                        }
                        mlua::Receiver::Object(p) => p as u32,
                    };
                    let ty = if let Some(&h) = model.id_to_frame.get(&id) {
                        model
                            .arena
                            .frame(h)
                            .map_or("Frame", |f| super::object::type_chain(f.kind)[0])
                    } else if let Some(&rh) = model.id_to_region.get(&id) {
                        super::region::region_type_name(model, rh)
                    } else {
                        return Err(mlua::Error::runtime(super::object::ERR_WRONG_TYPE));
                    };
                    let v = vm.str(ty.as_bytes());
                    if vm.heap.take_oom() {
                        return Err(mlua::Error::MemoryError("not enough memory".into()));
                    }
                    vm.push(v);
                    Ok(1)
                })?
            }
            "GetNumPoints" => {
                lua.create_app_function::<Model, _>("GetNumPoints", |model, vm, nargs| {
                    let id = match Lua::receiver_of(vm, nargs) {
                        mlua::Receiver::NotTable => {
                            return Err(mlua::Error::runtime(super::object::ERR_NON_TABLE));
                        }
                        mlua::Receiver::NoObject => {
                            return Err(mlua::Error::runtime(super::object::ERR_NO_OBJECT));
                        }
                        mlua::Receiver::Object(p) => p as u32,
                    };
                    let count = if let Some(&h) = model.id_to_frame.get(&id) {
                        model.layout_inputs.get(&h).map_or(0, |i| i.anchors.len())
                    } else if let Some(&rh) = model.id_to_region.get(&id) {
                        model.region_data.get(&rh).map_or(0, |d| d.anchors.len())
                    } else {
                        return Err(mlua::Error::runtime(super::object::ERR_WRONG_TYPE));
                    };
                    vm.push(mlua::benilla_lua::Value::Num(count as f64));
                    Ok(1)
                })?
            }
            "IsObjectType" => {
                lua.create_app_function::<Model, _>("IsObjectType", |model, vm, nargs| {
                    let id = match Lua::receiver_of(vm, nargs) {
                        mlua::Receiver::NotTable => {
                            return Err(mlua::Error::runtime(super::object::ERR_NON_TABLE));
                        }
                        mlua::Receiver::NoObject => {
                            return Err(mlua::Error::runtime(super::object::ERR_NO_OBJECT));
                        }
                        mlua::Receiver::Object(p) => p as u32,
                    };
                    let (chain, who_name): (&'static [&'static str], Option<&str>) =
                        if let Some(&h) = model.id_to_frame.get(&id) {
                            let f = model.arena.frame(h);
                            (
                                f.map_or(&["Frame", "Region"], |f| {
                                    super::object::type_chain(f.kind)
                                }),
                                f.and_then(|f| f.name.as_deref()),
                            )
                        } else if let Some(&rh) = model.id_to_region.get(&id) {
                            let name = model.arena.region(rh).and_then(|r| r.name.as_deref());
                            let chain: &'static [&'static str] =
                                match super::region::region_type_name(model, rh) {
                                    "FontString" => &["FontString", "Region"],
                                    "Texture" => &["Texture", "Region"],
                                    _ => &["Region"],
                                };
                            (chain, name)
                        } else {
                            return Err(mlua::Error::runtime(super::object::ERR_WRONG_TYPE));
                        };
                    let arg = if nargs >= 2 {
                        vm.args(nargs)[1]
                    } else {
                        mlua::benilla_lua::Value::Nil
                    };
                    let matched = match arg.unpack() {
                        mlua::benilla_lua::value::V::Str(s) => {
                            let bytes = vm.heap.str(s);
                            std::str::from_utf8(bytes)
                                .ok()
                                .map(|want| chain.iter().any(|t| want.eq_ignore_ascii_case(t)))
                        }
                        mlua::benilla_lua::value::V::Num(_) => {
                            // Numbers coerce to a string (`lua_isstring`), which matches no type.
                            Some(false)
                        }
                        _ => None,
                    };
                    match matched {
                        Some(true) => vm.push(mlua::benilla_lua::Value::Num(1.0)),
                        Some(false) => vm.push(mlua::benilla_lua::Value::Nil),
                        None => {
                            let who = who_name.unwrap_or("<unnamed>");
                            return Err(mlua::Error::runtime(format!(
                                "Usage: {who}:IsObjectType(\"TYPE\")"
                            )));
                        }
                    }
                    Ok(1)
                })?
            }
            _ => lua.create_function(move |lua, args: MultiValue| {
                // The receiver is argument 1, borrowed: a `Value::Table` clone would register a
                // second ref-thread reference on the hottest verbs.
                // The member prologue (`0x7a2030`'s, as every method's): no table, no object at
                // `[0]`, an object that is no widget, each its own line.
                let side = {
                    let Some(Value::Table(this)) = args.iter().next() else {
                        return Err(mlua::Error::runtime(super::object::ERR_NON_TABLE));
                    };
                    side_of(lua, this)?
                };
                match side {
                    Some(Side::Frame) => on_frame(lua, args),
                    Some(Side::Region) => on_region(lua, args),
                    None => Err(mlua::Error::runtime(super::object::ERR_WRONG_TYPE)),
                }
            })?,
        };
        frame.set(name, shared.clone())?;
        region.set(name, shared.clone())?;
        for leaf in &leaves {
            leaf.set(name, shared.clone())?;
        }
    }
    Ok(())
}
