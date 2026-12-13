//! The world mouseover's publisher (`0x492890`) and the engine half of a hover leave. The world's
//! pick publishes through the change check (`0x482090`), and a leave publishes inside the hover
//! walk, which runs the old frame's leave before the new frame's enter (`0x766229`, `0x766239`):
//! the WorldFrame's (`0x483b10`) and a nameplate's (`0x7cb8b0`) publish the empty mouseover, and
//! the Minimap's (`0x4eb880`) hides `GameTooltip`. So the tooltip a window's `OnEnter` takes is
//! never torn down by the hover it replaced.
//!
//! The WorldFrame's enter is the base one (`0x76b6a0`) and publishes nothing: the world gains the
//! mouseover from its own update (`0x481790`), which picks only while the WorldFrame holds the
//! hover (`0x4817ae`), the app's world drive.

use mlua::Lua;

use crate::widget::{FrameHandle, FrameKind, KindState, HIGHLIGHT_LAYER_BIT};

use super::live::LiveQuery;
use super::{event, Model, UiScript};

/// The question the world's pick asks before it publishes: whether the camera is in freelook,
/// which blanks the WorldFrame's pick from the call that entered it (`0x483e80` sets
/// `[wf+0x38c]&2`).
pub struct FreelookQuery;

impl LiveQuery for FreelookQuery {
    type Answer = bool;
}

/// What a frame's leave notify (`vtbl+0x50`) does beyond its `OnLeave`.
enum LeaveClass {
    /// `0x483b10`: the base leave, then the empty mouseover.
    World,
    /// `0x7cb8b0`: the empty mouseover, then the Button's leave.
    Nameplate,
    /// `0x4eb880`: `GameTooltip` hidden, then the base leave.
    Minimap,
    Other,
}

fn leave_class(model: &Model, h: FrameHandle) -> LeaveClass {
    match model.arena.frame(h).map(|f| f.kind) {
        Some(FrameKind::WorldFrame) => LeaveClass::World,
        Some(FrameKind::Minimap) => LeaveClass::Minimap,
        Some(_) if model.nameplates.is_plate(h) => LeaveClass::Nameplate,
        _ => LeaveClass::Other,
    }
}

/// A frame's leave notify, by its class, around its `OnLeave`; `script` is the id whose `OnLeave`
/// fires, `None` where the notify skips it (a disabled Button's `0x7794e0`). The walk's motion
/// leave and the removal tail's leave (`0x764cce`) both come here. The notify's own argument, 0 for
/// a motion leave and 1 for a removal, only clears the drag arm (`0x76b725`); `OnLeave` runs
/// through the plain runner (`0x76b753` → `0x702690`), which sets no arg global.
pub(super) fn leave(lua: &Lua, h: FrameHandle, script: Option<u32>) {
    // An enabled Button's leave refreshes its label after the base leave and its `OnLeave`
    // (`0x7794f4` → `0x76b6f0`, then `0x779502`).
    let refresh = |lua: &Lua| {
        if script.is_some() {
            super::button::refresh_label(&mut model(lua), h);
        }
    };
    // A hyperlink button's leave is its text frame's `OnHyperlinkLeave` (`0x7a34e0`), in place of
    // the Button's.
    if super::hyperlink::hover(lua, h, false) {
        refresh(lua);
        return;
    }
    let class = leave_class(&model(lua), h);
    match class {
        // `0x7cb8bf`: `0x492890` with an empty mouseover and an empty "previous", first.
        LeaveClass::Nameplate => {
            publish(lua, None);
        }
        // `0x4eb88e`–`0x4eb898`: the shown bit, then the hide slot, whoever holds it.
        LeaveClass::Minimap => hide_tooltip(lua),
        LeaveClass::World | LeaveClass::Other => {}
    }
    if let Some(id) = script {
        // The base leave turns HIGHLIGHT off before its `OnLeave` (`0x76b712`-`0x76b720`).
        set_hover_highlight(&mut model(lua), h, false);
        if let Err(e) = event::fire_widget_handler(lua, id, "OnLeave", Vec::new()) {
            model(lua).record_lua_error(&e);
        }
    }
    refresh(lua);
    // `0x483b1d` runs the base leave first; then, only while the WorldFrame's own last publish is
    // not empty (`0x483b30`), the empty one (`0x483b46`).
    if let LeaveClass::World = class {
        publish(lua, None);
    }
}

/// A frame's enter notify (`vtbl+0x4c`) with `script` the id whose `OnEnter` fires: the walk's
/// motion enter and an enabled Button's `Enable()` while hovered (`0x77918e`) both come here. A
/// hyperlink button's enter is its text frame's `OnHyperlinkEnter` (`0x7a34b0`); the base
/// enter's plain runner (`0x76b6e5` → `0x702690`) sets no arg global. An enabled Button
/// refreshes its label after the base enter and its `OnEnter` (`0x76b6a0`, then `0x7794ab`).
pub(super) fn enter(lua: &Lua, h: FrameHandle, script: u32) {
    if !super::hyperlink::hover(lua, h, true) {
        // The base enter turns HIGHLIGHT on before its `OnEnter` (`0x76b6bf`-`0x76b6cd`).
        set_hover_highlight(&mut model(lua), h, true);
        if let Err(e) = event::fire_widget_handler(lua, script, "OnEnter", Vec::new()) {
            model(lua).record_lua_error(&e);
        }
    }
    super::button::refresh_label(&mut model(lua), h);
}

/// The base enter's and leave's HIGHLIGHT write (`0x76a710(4)`, `0x76a730(4)`), skipped while the
/// frame's highlight is locked (`[frame+0xf8]`, `0x76b6bf`, `0x76b712`), which only a Button's
/// `LockHighlight` sets.
fn set_hover_highlight(model: &mut Model, h: FrameHandle, on: bool) {
    let Some(frame) = model.arena.frame_mut(h) else {
        return;
    };
    if matches!(&frame.kind_state, KindState::Button(bs) if bs.locked_highlight) {
        return;
    }
    if on {
        frame.disabled_layers &= !HIGHLIGHT_LAYER_BIT;
    } else {
        frame.disabled_layers |= HIGHLIGHT_LAYER_BIT;
    }
}

/// The publisher behind the change check: an unchanged mouseover does nothing (`0x4820b5`). A
/// change away from a published one requests the fade on `GameTooltip` (`0x4928d5`, `0x492909` →
/// `0x530ae0`), whoever holds it, after `"mouseover"` stops naming the old unit (the pair is zeroed
/// at `0x4928e8` first). Returns whether it changed.
pub(super) fn publish(lua: &Lua, guid: Option<u64>) -> bool {
    let (prev, tooltip) = {
        let mut model = model(lua);
        if model.world_mouseover == guid {
            return false;
        }
        let prev = std::mem::replace(&mut model.world_mouseover, guid);
        // The token resolver reads the pair (`0x515970`), so `"mouseover"` names a unit only while
        // it is the published guid; the app pushes the new unit after the publish. The old unit's
        // stand-in entry goes with it, unless the target still names it.
        if model
            .pushed_unit("mouseover")
            .is_some_and(|u| Some(u.guid) != guid)
        {
            model.units_by_lower.remove("mouseover");
        }
        let old = model.unit_guids.mouseover;
        if old != 0 && Some(old) != guid {
            model.unit_guids.mouseover = 0;
            if old != model.unit_guids.target {
                model.unit_guids.held.remove(&old);
            }
        }
        (prev, model.arena.lookup("GameTooltip"))
    };
    if let (Some(_), Some(h)) = (prev, tooltip) {
        super::tooltip::fade_out(lua, h);
    }
    true
}

/// The Minimap's direct hide of `GameTooltip`: the shown bit, then the hide slot, with no fade
/// (`0x4eb15e`–`0x4eb166`, `0x4eb55f`–`0x4eb567`, `0x4eb88e`–`0x4eb898`).
fn hide_tooltip(lua: &Lua) {
    let tooltip = model(lua).arena.lookup("GameTooltip");
    if let Some(h) = tooltip {
        super::visibility::set_shown(lua, h, false);
    }
}

/// The Minimap's probe (`0x4eb0c0`, its `vtbl+0x3c`) found the cursor outside it: a blip still
/// held is dropped and `GameTooltip` hidden (`0x4eb0ee`, `0x4eb12b`–`0x4eb166`). The walk probes
/// the Minimap while it holds the capture (`0x7661ca`), and in the sweep when no frame ahead of it
/// took the hit.
pub(super) fn minimap_probe_miss(lua: &Lua) {
    if model(lua).minimap_blip.take().is_some() {
        hide_tooltip(lua);
    }
}

fn model(lua: &Lua) -> mlua::AppDataRefMut<'_, Model> {
    lua.app_data_mut::<Model>().expect("model app_data")
}

impl UiScript {
    /// The world mouseover's guid as last published (`[0xb4e2c8]`), a unit, a GameObject or a
    /// corpse; `None` once the pick or a hover leave published the empty one.
    pub fn world_mouseover(&self) -> Option<u64> {
        self.model_ref().world_mouseover
    }

    /// Whether the camera is in freelook as of here ([`FreelookQuery`]), through the lent host;
    /// `None` with no host to ask.
    pub fn freelook_now(&self) -> Option<bool> {
        super::live::ask(&self.lua, &FreelookQuery)
    }

    /// Publish the world pick's mouseover ([`publish`]): the caller then pushes a unit's
    /// `"mouseover"` and builds its plate. Returns whether it changed.
    pub fn publish_world_mouseover(&mut self, guid: Option<u64>) -> bool {
        publish(&self.lua, guid)
    }

    /// Seat a published unit in the token resolver, held with its `UNIT_FIELD_TARGET`: the
    /// publisher writes the pair (`0x492890`) before it signals (`0x4929b3`), so `"mouseover"`
    /// names the unit inside its `UPDATE_MOUSEOVER_UNIT`, and it stays the global until the next
    /// publish.
    pub fn seat_world_mouseover_unit(&mut self, guid: u64, target: u64) {
        let mut model = self.model_mut();
        if model.world_mouseover == Some(guid) {
            model.unit_guids.mouseover = guid;
            model.unit_guids.held.insert(guid, target);
        }
    }

    /// Whether the walk probes the Minimap with the cursor on it: it holds the hover, which a hit
    /// in the sweep makes it, or the capture, whose probe runs before the sweep (`0x7661ca`). Its
    /// probe shows and drops the blip tooltip.
    pub fn minimap_probed(&self) -> bool {
        let model = self.model_ref();
        [model.mouseover, model.mouse_capture]
            .into_iter()
            .flatten()
            .filter_map(|h| model.arena.frame(h))
            .any(|f| f.kind == FrameKind::Minimap)
    }

    /// The blip whose tooltip [`Self::minimap_tooltip`] put up, while the probe holds it.
    pub fn minimap_blip(&self) -> Option<String> {
        self.model_ref().minimap_blip.clone()
    }

    /// The probe found no blip under the cursor inside the Minimap: it drops the held one and hides
    /// `GameTooltip`, whoever holds it (`0x4eb54c`–`0x4eb567`).
    pub fn minimap_blip_lost(&mut self) {
        if self.model_mut().minimap_blip.take().is_some() {
            hide_tooltip(&self.lua);
        }
    }
}
