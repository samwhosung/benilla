//! The nameplate ABI as four vanilla addons read it, one idiom per test:
//! `pfUI/modules/nameplates.lua`, `ShaguTweaks/libs/libnameplate.lua`,
//! `CustomNameplates/CustomNameplates.lua` and `_Nameplates/_Nameplates.lua`.

use crate::script::{PlateAction, PlateClick, PlateGeometry, PlateState, ScriptCall, UiScript};

/// A VM with a `WorldFrame` to hang plates off, all [`UiScript::sync_nameplates`] requires.
fn vm() -> UiScript {
    let mut s = super::common::script();
    s.set_screen_size(1024.0, 768.0);
    // Stock `Fonts.xml` sets it; a plate or bubble built without it has no font and draws no text.
    s.run(r#"NAMEPLATE_FONT = "Fonts\\FRIZQT__.TTF""#).unwrap();
    s.run(r#"WorldFrame = CreateFrame("WorldFrame", "WorldFrame") WorldFrame:SetAllPoints()"#)
        .unwrap();
    s.resolve();
    s
}

/// A 1280 px window, where one gx unit is 1280 px, so the 0.1 × 0.025 plate is 128 × 32.
fn geometry() -> PlateGeometry {
    PlateGeometry {
        width: 128.0,
        height: 32.0,
        bar_off_x: 4.0,
        bar_off_y: 4.0,
        bar_width: 103.0,
        bar_height: 9.0,
        level_off_x: 11.8,
        level_off_y: 9.1,
        skull_size: 12.8,
        raid_size: 25.6,
        name_height: 12.8,
        level_height: 11.0,
        shadow_offset: 1.0,
    }
}

fn plate(name: &str, health: f32, max: f32) -> PlateState {
    PlateState {
        // A hash of the name stands in for the GUID: stable per unit, distinct between units.
        key: name.bytes().map(u64::from).sum(),
        top_centre: (500.0, 400.0),
        health,
        max_health: max,
        bar_colour: [1.0, 0.0, 0.0],
        name: name.to_string(),
        level: Some(12),
        skull: false,
        level_colour: [1.0, 1.0, 0.0],
        raid_icon: None,
        alpha: 255,
        lit: false,
        hovered: false,
    }
}

/// Drive N plates and settle the layout, the way one app frame does.
fn drive(s: &mut UiScript, states: &[PlateState]) {
    s.sync_nameplates(geometry(), states);
    s.resolve();
}

/// pfUI and ShaguTweaks walk only the children past a count they never reset, so the list must not
/// shrink or reorder: a retired plate keeps its slot.
#[test]
fn the_worldframe_child_list_only_grows_and_keeps_its_order() {
    let mut s = vm();
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        0
    );

    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Bear", 10.0, 90.0)],
    );
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        2
    );

    // One unit leaves: its plate hides, and the list keeps its length.
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        2
    );
    assert!(s
        .eval::<bool>(
            "local a, b = WorldFrame:GetChildren() return a:IsShown() == 1 and b:IsShown() == nil"
        )
        .unwrap());

    // A new unit takes the pooled plate back: the count stays 2.
    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Boar", 5.0, 50.0)],
    );
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        2
    );
    assert_eq!(s.nameplate_pool_len(), 2);
}

/// pfUI's `IsNamePlate` (`nameplates.lua:70`) and ShaguTweaks' (`libnameplate.lua:12`): a `Button`
/// whose first region is a `Texture` reading `Interface\Tooltips\Nameplate-Border`.
#[test]
fn a_plate_identifies_by_button_plus_the_border_texture() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            r#"
            local plate = WorldFrame:GetChildren()
            if plate:GetObjectType() ~= "Button" then return false end
            local region = plate:GetRegions()
            if not region or not region.GetTexture then return false end
            if region:GetObjectType() ~= "Texture" then return false end
            return region:GetTexture() == "Interface\\Tooltips\\Nameplate-Border"
        "#
        )
        .unwrap());
}

/// Six regions in `CustomNameplates.lua:212`'s order (`Border, Glow, Name, Level, Boss,
/// RaidTargetIcon`) and one child; pfUI blanks a seventh region, and a second child as a cast bar.
#[test]
fn the_region_and_child_tuples_are_six_and_one() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);

    assert_eq!(
        s.eval::<i64>("local p = WorldFrame:GetChildren() return p:GetNumRegions()")
            .unwrap(),
        6
    );
    assert_eq!(
        s.eval::<i64>("local p = WorldFrame:GetChildren() return p:GetNumChildren()")
            .unwrap(),
        1
    );
    assert!(s
        .eval::<bool>(
            r#"
            local p = WorldFrame:GetChildren()
            local border, glow, name, level, levelicon, raidicon = p:GetRegions()
            return border:GetTexture()   == "Interface\\Tooltips\\Nameplate-Border"
               and glow:GetTexture()     == "Interface\\Tooltips\\Nameplate-Glow"
               and name:GetObjectType()  == "FontString"
               and level:GetObjectType() == "FontString"
               and levelicon:GetTexture() == "Interface\\TargetingFrame\\UI-TargetingFrame-Skull"
               and raidicon:GetTexture() == "Interface\\TargetingFrame\\UI-RaidTargetingIcons"
        "#
        )
        .unwrap());
    // `libnameplate.lua:39` takes the one child as the health bar: a StatusBar whose only region
    // is its fill.
    assert!(s
        .eval::<bool>(
            r#"
            local p = WorldFrame:GetChildren()
            local healthbar = p:GetChildren()
            if healthbar:GetObjectType() ~= "StatusBar" then return false end
            if healthbar:GetNumRegions() ~= 1 then return false end
            local fill = healthbar:GetStatusBarTexture()
            return fill:GetTexture() == "Interface\\TargetingFrame\\UI-TargetingFrame-BarFill"
        "#
        )
        .unwrap());
}

/// `_Nameplates.lua:163` rejects a plate unless its name is anchored `BOTTOM` to `CENTER` and its
/// level `CENTER` to `BOTTOMRIGHT`, the reference's own anchors (`0x7cb456`, `0x7cb7f5`).
#[test]
fn the_two_fontstring_anchors_are_what_nameplates_validates() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            r#"
            local plate = WorldFrame:GetChildren()
            local Name, Level
            for _, region in ipairs({ plate:GetRegions() }) do
                if region:GetObjectType() == "FontString" then
                    local point, _, relativePoint = region:GetPoint()
                    if point == "BOTTOM" and relativePoint == "CENTER" then Name = region end
                    if point == "CENTER" and relativePoint == "BOTTOMRIGHT" then Level = region end
                end
            end
            return Name ~= nil and Level ~= nil
        "#
        )
        .unwrap());
}

/// `GetValue` (`0x78f5d0`) is raw health, `[bar+0x320]`, not the fill fraction (`0x783380`), and
/// `GetMinMaxValues` is `(0, maxHealth)`; pfUI (`:595`) and CustomNameplates (`:471`) divide them.
#[test]
fn the_healthbar_reports_raw_health_and_its_max() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            r#"
            local healthbar = WorldFrame:GetChildren():GetChildren()
            local min, max = healthbar:GetMinMaxValues()
            return healthbar:GetValue() == 30 and min == 0 and max == 40
        "#
        )
        .unwrap());
}

/// `_Nameplates.lua:164` and pfUI's bubble filter skip any WorldFrame child with a name.
#[test]
fn a_plate_is_anonymous() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>("return WorldFrame:GetChildren():GetName() == nil")
        .unwrap());
}

/// Addons key per-plate state on the plate object: pfUI's `registry[plate]` (`:342`) and
/// `_Nameplates.Frames[Nameplate]` (`:205`).
#[test]
fn a_retired_plate_returns_as_the_same_lua_object() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run("FirstPlate = WorldFrame:GetChildren()").unwrap();
    drive(&mut s, &[]);
    drive(&mut s, &[plate("Bear", 10.0, 90.0)]);
    assert!(s
        .eval::<bool>("return WorldFrame:GetChildren() == FirstPlate")
        .unwrap());
}

/// The pool is keyed by the unit's GUID, not by the driver's distance order, which changes when two
/// units cross; addons cache per-unit state on the plate.
#[test]
fn a_plate_belongs_to_its_unit_across_a_sort_order_swap() {
    let mut s = vm();
    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Bear", 10.0, 90.0)],
    );
    s.run(
        r#"
        WolfPlate = nil
        for _, p in ipairs({ WorldFrame:GetChildren() }) do
            local _, _, name = p:GetRegions()
            if name:GetText() == "Wolf" then WolfPlate = p end
        end
    "#,
    )
    .unwrap();
    assert!(s.eval::<bool>("return WolfPlate ~= nil").unwrap());

    // The units cross: the driver now sorts Bear first.
    drive(
        &mut s,
        &[plate("Bear", 10.0, 90.0), plate("Wolf", 30.0, 40.0)],
    );
    assert!(s
        .eval::<bool>(
            r#"
            local _, _, name = WolfPlate:GetRegions()
            return name:GetText() == "Wolf"
        "#
        )
        .unwrap());
}

/// pfUI (`:879`) and CustomNameplates (`:287`) find the target plate as the one at alpha 1; with a
/// target up, every other plate is dimmed.
#[test]
fn the_target_plate_is_the_opaque_one() {
    let mut s = vm();
    let mut target = plate("Wolf", 30.0, 40.0);
    let mut other = plate("Bear", 10.0, 90.0);
    target.alpha = 255;
    other.alpha = 127;
    drive(&mut s, &[target, other]);
    assert!(s
        .eval::<bool>(
            "local a, b = WorldFrame:GetChildren() return a:GetAlpha() == 1 and b:GetAlpha() < 1"
        )
        .unwrap());
}

/// pfUI's bar `OnValueChanged` (`:393`) finds the plate by `this:GetParent()`; the reference sets
/// the bar from a GUID-watch callback that fires the handler (`0x7cc570`), inside the packet that
/// moved the field, never at the frame's gate.
#[test]
fn an_engine_health_write_fires_onvaluechanged_with_the_plate_as_parent() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"
        Fired = 0
        ParentIsPlate = false
        local plate = WorldFrame:GetChildren()
        local healthbar = plate:GetChildren()
        healthbar:SetScript("OnValueChanged", function()
            Fired = Fired + 1
            ParentIsPlate = (this:GetParent() == plate)
        end)
    "#,
    )
    .unwrap();
    let wolf = plate("Wolf", 30.0, 40.0).key;
    // The frame's gate keeping the plate moves no bar, whatever the frame's health reads.
    drive(&mut s, &[plate("Wolf", 12.0, 40.0)]);
    assert_eq!(s.eval::<i64>("return Fired").unwrap(), 0);
    // The watcher (`0x7cc570`) sets the range, which re-fires the held value, then the value.
    s.nameplate_health(wolf, 12.0, 40.0);
    assert_eq!(s.eval::<i64>("return Fired").unwrap(), 2);
    assert!(s.eval::<bool>("return ParentIsPlate").unwrap());
    // Health and maximum both moved: one watcher each, the range fire twice, the value once.
    s.nameplate_health(wolf, 20.0, 50.0);
    s.nameplate_health(wolf, 20.0, 50.0);
    assert_eq!(s.eval::<i64>("return Fired").unwrap(), 5);
    // The maximum alone moved: its watcher (field `0x58`) runs once, the range re-firing the held
    // value, and the equal value stores nothing.
    s.nameplate_health(wolf, 20.0, 60.0);
    assert_eq!(s.eval::<i64>("return Fired").unwrap(), 6);
    // Another unit's watch moves nothing here.
    s.nameplate_health(wolf + 1, 1.0, 60.0);
    assert_eq!(s.eval::<i64>("return Fired").unwrap(), 6);
}

/// The retire unwatches nothing (`0x608a10`): a hidden plate's bar follows its last unit until a
/// bind moves its watch (`0x7cc3e2` → `0x7cc5d0`), and the unit's going drops it.
#[test]
fn a_retired_plates_bar_follows_its_last_unit_until_the_unit_goes() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    drive(&mut s, &[]);
    let value = |s: &mut UiScript| {
        s.eval::<f64>("return WorldFrame:GetChildren():GetChildren():GetValue()")
            .unwrap()
    };
    s.nameplate_health(wolf.key, 25.0, 40.0);
    assert_eq!(
        value(&mut s),
        25.0,
        "the hidden plate's bar still watches the wolf"
    );
    s.nameplate_unit_gone(wolf.key);
    s.nameplate_health(wolf.key, 5.0, 40.0);
    assert_eq!(
        value(&mut s),
        25.0,
        "the wolf's object took its watches with it"
    );
}

/// The driver writes a plate's static properties once, at creation, so an addon's takeover (pfUI
/// blanks all six regions, ShaguTweaks reparents the raid icon) survives.
#[test]
fn the_driver_does_not_overwrite_an_addons_takeover() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"
        local plate = WorldFrame:GetChildren()
        for _, region in ipairs({ plate:GetRegions() }) do
            if region.SetTexture then region:SetTexture("") end
        end
    "#,
    )
    .unwrap();
    // Several frames of driving: health moves and the plate re-seats.
    for hp in [29.0, 28.0, 27.0] {
        let mut state = plate("Wolf", hp, 40.0);
        state.top_centre = (500.0 + hp, 400.0);
        drive(&mut s, &[state]);
    }
    assert!(s
        .eval::<bool>(
            r#"
            local border = WorldFrame:GetChildren():GetRegions()
            return border:GetTexture() == "" or border:GetTexture() == nil
        "#
        )
        .unwrap());
}

/// The glow art has no alpha and is mostly black, so the reference blends it ADD (`0x7cb36a`); as
/// BLEND it is an opaque box. Deviation: we paint no rim, which reads as hard edges in our
/// pipeline, but the region stays shown, ADD and textured. The border check fails an empty extract.
#[test]
fn a_hovered_plate_emits_no_glow_quad() {
    use crate::script::QuadContent;
    let mut s = vm();
    let mut p = plate("Wolf", 30.0, 40.0);
    p.hovered = true;
    p.lit = true;
    drive(&mut s, &[p]);
    s.tick(0.0);

    assert!(s
        .eval::<bool>(
            r#"local _, glow = WorldFrame:GetChildren():GetRegions()
               return glow:IsShown() == 1
                  and glow:GetTexture() == "Interface\\Tooltips\\Nameplate-Glow"
                  and glow:GetBlendMode() == "ADD""#
        )
        .unwrap());

    let paths: Vec<String> = s
        .extract()
        .iter()
        .filter_map(|q| match &q.content {
            QuadContent::Texture { path, .. } => path.clone(),
            _ => None,
        })
        .collect();
    assert!(
        !paths.iter().any(|p| p.contains("Nameplate-Glow")),
        "the hovered plate's glow must not be painted; quads were {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.contains("Nameplate-Border")),
        "the plate's border must still paint; quads were {paths:?}"
    );
}

/// Text on a plate skips the UI grid snap: the plate's rect snaps to the finer device grid as it
/// slides, and a text top snapped to the logical grid would jump a pixel against it. The flag is
/// the owning frame's, so an addon's own string on the plate gets it too.
#[test]
fn the_plates_texts_carry_the_world_seat_and_its_textures_do_not() {
    use crate::script::QuadContent;
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.tick(0.0);

    let seats: Vec<(String, bool)> = s
        .extract()
        .iter()
        .filter_map(|q| match &q.content {
            QuadContent::Text {
                text: Some(t),
                world_seat,
                ..
            } => Some((t.clone(), *world_seat)),
            _ => None,
        })
        .collect();
    assert_eq!(
        seats,
        vec![("Wolf".to_string(), true), ("12".to_string(), true)],
        "the plate draws exactly its name and level, both seated off the UI grid"
    );

    // A FontString on an ordinary frame stays on the grid.
    s.run(
        r#"local f = CreateFrame("Frame", "Chrome", UIParent) f:SetAllPoints()
           local t = f:CreateFontString("ChromeText") t:SetAllPoints()
           t:SetFont("Fonts\\FRIZQT__.TTF", 12) t:SetText("Chrome")"#,
    )
    .unwrap();
    s.resolve();
    assert!(s.extract().iter().any(|q| matches!(
        &q.content,
        QuadContent::Text { text: Some(t), world_seat: false, .. } if t == "Chrome"
    )));

    // An addon's own string on the plate, as pfUI draws its text, gets the same seat.
    s.run(
        r#"local plate = WorldFrame:GetChildren()
           local t = plate:CreateFontString() t:SetAllPoints()
           t:SetFont("Fonts\\FRIZQT__.TTF", 12) t:SetText("pfName")"#,
    )
    .unwrap();
    s.resolve();
    assert!(
        s.extract().iter().any(|q| matches!(
            &q.content,
            QuadContent::Text { text: Some(t), world_seat: true, .. } if t == "pfName"
        )),
        "an addon's FontString on the plate seats off the UI grid too"
    );
}

/// Only the stock glow art on an ADD region goes unpainted; an addon's own glow texture paints.
#[test]
fn an_addon_that_retextures_the_glow_gets_its_art_painted() {
    use crate::script::QuadContent;
    let mut s = vm();
    let mut p = plate("Wolf", 30.0, 40.0);
    p.hovered = true;
    drive(&mut s, &[p]);
    s.mouse_move(500.0, 384.0);
    s.tick(0.0);
    s.run(
        r#"local _, glow = WorldFrame:GetChildren():GetRegions()
           glow:SetTexture("Interface\\AddOns\\pfUI\\img\\glow")"#,
    )
    .unwrap();
    s.resolve();

    assert!(s
        .extract()
        .iter()
        .filter_map(|q| match &q.content {
            QuadContent::Texture { path, .. } => path.clone(),
            _ => None,
        })
        .any(|p| p.contains("pfUI")));
}

/// pfUI reads `glow:IsShown()` as the mouseover signal (`:601`, `:880`), so the glow shows on hover
/// though it paints nothing.
#[test]
fn the_glow_region_is_the_mouseover_signal() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            "local _, glow = WorldFrame:GetChildren():GetRegions() return glow:IsShown() == nil"
        )
        .unwrap());
    let mut hovered = plate("Wolf", 30.0, 40.0);
    hovered.hovered = true;
    drive(&mut s, &[hovered]);
    assert!(s
        .eval::<bool>(
            "local _, glow = WorldFrame:GetChildren():GetRegions() return glow:IsShown() == 1"
        )
        .unwrap());
}

/// The level and the skull (a world boss, or ten levels up) share one seat; pfUI reads
/// `levelicon:IsShown()` and CustomNameplates `Boss:IsVisible()`.
#[test]
fn the_skull_replaces_the_level_number() {
    let mut s = vm();
    let mut skulled = plate("Wolf", 30.0, 40.0);
    skulled.skull = true;
    drive(&mut s, &[skulled]);
    assert!(s
        .eval::<bool>(
            r#"
            local _, _, _, level, levelicon = WorldFrame:GetChildren():GetRegions()
            return level:IsShown() == nil and levelicon:IsShown() == 1
                   and levelicon:IsVisible() == 1
        "#
        )
        .unwrap());
}

/// A level not yet known, with no skull, leaves the seat empty.
#[test]
fn a_unit_with_no_level_yet_wears_no_skull() {
    let mut s = vm();
    let mut unknown = plate("Wolf", 30.0, 40.0);
    unknown.level = None;
    drive(&mut s, &[unknown]);
    assert!(s
        .eval::<bool>(
            r#"
            local _, _, _, level, levelicon = WorldFrame:GetChildren():GetRegions()
            return level:IsShown() == nil and levelicon:IsShown() == nil
        "#
        )
        .unwrap());
}

#[test]
fn a_plate_created_after_the_first_frame_is_laid_out() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    // A second unit on a later frame, with no free slot and no geometry change.
    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Bear", 10.0, 90.0)],
    );
    let (w, h): (f32, f32) = s
        .eval("local _, b = WorldFrame:GetChildren() return b:GetWidth(), b:GetHeight()")
        .unwrap();
    assert_eq!((w, h), (128.0, 32.0), "the second plate has the plate size");
    // Its regions are anchored to it, or `GetLeft` would not answer.
    assert!(s
        .eval::<bool>(
            r#"local _, b = WorldFrame:GetChildren()
               local border = b:GetRegions()
               return border:GetLeft() == b:GetLeft() and border:GetRight() == b:GetRight()"#
        )
        .unwrap());
}

/// An addon's frame under `WorldFrame` (`pfUICombatScreen`, `_NameplatesFrame`) shares the list
/// with the plates, whose `GetName` is always nil (`0x7a1390`).
#[test]
fn an_addon_frame_under_the_worldframe_is_not_a_plate() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(r#"CreateFrame("Frame", "pfUICombatScreen", WorldFrame)"#)
        .unwrap();
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        2
    );
    assert_eq!(
        s.eval::<i64>(
            r#"
            local found = 0
            for _, frame in ipairs({ WorldFrame:GetChildren() }) do
                local region = frame:GetRegions()
                if frame:GetObjectType() == "Button" and region and region.GetTexture
                   and region:GetTexture() == "Interface\\Tooltips\\Nameplate-Border" then
                    found = found + 1
                end
            end
            return found
        "#
        )
        .unwrap(),
        1
    );
}

/// A plate is a mouse-enabled `Button` (`CSimpleButton`'s constructor writes `[+0xcc] = 0x4`), so
/// hovering it takes the mouse focus from the world; the widget layer then names the plate's unit,
/// as the reference's OnEnter (`0x7cb850`) publishes `[0xb4e2c8]`.
#[test]
fn hovering_a_plate_names_its_unit() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);

    assert_eq!(s.hovered_nameplate(), None, "nothing hovered yet");
    // The plate hangs 32 units below its top centre (500, 400), so this is its middle.
    s.mouse_move(500.0, 384.0);
    assert_eq!(s.hovered_nameplate(), Some(key));
    // Off the plate the WorldFrame takes the focus again.
    s.mouse_move(50.0, 50.0);
    assert_eq!(s.hovered_nameplate(), None);
}

/// The calls the plates' clicks made, from a harness that keeps them ([`UiScript::keep_calls`]).
fn plate_clicks(s: &mut UiScript) -> Vec<PlateClick> {
    s.take_script_calls()
        .into_iter()
        .filter_map(|call| match call {
            ScriptCall::PlateClick(click) => Some(click),
            _ => None,
        })
        .collect()
}

/// The reference's click slot (`0x7cb910`) hands the plate's unit to `0x4949f0` as a call inside
/// the click, the left button's select; the plate registers its Up clicks alone (`0x7cb637`
/// stores `0x500`), so a press calls nothing.
#[test]
fn a_completed_click_on_a_plate_calls_its_units_select() {
    let mut s = vm();
    s.keep_calls();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);
    s.mouse_move(500.0, 384.0);

    s.mouse_button(500.0, 384.0, "LeftButton", true);
    assert!(
        plate_clicks(&mut s).is_empty(),
        "a press is not a click: the plate fires on the UP edge only"
    );
    s.mouse_button(500.0, 384.0, "LeftButton", false);
    assert_eq!(
        plate_clicks(&mut s),
        [PlateClick {
            guid: key,
            action: PlateAction::Select,
            scripted: false,
            may_cast: true,
        }]
    );
}

/// `0x500` includes RightButtonUp (`0x7cb637` writes `[this+0x330]`), where a plain `Button`
/// registers LeftButtonUp alone; `0x4949f0` forks on the bit: 1 selects (`0x4925d0`), 4 selects
/// and interacts (`0x492820`).
#[test]
fn a_physical_right_click_on_a_plate_calls_its_units_interact() {
    let mut s = vm();
    s.keep_calls();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);
    s.mouse_move(500.0, 384.0);

    s.mouse_button(500.0, 384.0, "RightButton", true);
    assert!(
        plate_clicks(&mut s).is_empty(),
        "the UP lane only: `0x500` has no ButtonDown bit"
    );
    s.mouse_button(500.0, 384.0, "RightButton", false);
    let clicks = plate_clicks(&mut s);
    assert_eq!(clicks.len(), 1);
    assert_eq!(
        (clicks[0].guid, clicks[0].action),
        (key, PlateAction::Interact)
    );
    assert!(!clicks[0].scripted);
}

#[test]
fn a_middle_click_on_a_plate_fires_nothing() {
    let mut s = vm();
    s.keep_calls();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.mouse_move(500.0, 384.0);
    s.mouse_button(500.0, 384.0, "MiddleButton", true);
    s.mouse_button(500.0, 384.0, "MiddleButton", false);
    assert!(
        plate_clicks(&mut s).is_empty(),
        "`0x500` is Left|Right on the up edge and nothing else"
    );
}

/// pfUI's click-through (`nameplates.lua:1228`) calls `plate:Click`, which runs the one click slot
/// a release runs (`0x7826c0` → slot `0x94`) with the scripted flag (`0x7827b2`); the call carries
/// it, as no press of the mouse classed the unit.
#[test]
fn a_scripted_click_selects_too() {
    let mut s = vm();
    s.keep_calls();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);
    s.run(r#"WorldFrame:GetChildren():Click("RightButton")"#)
        .unwrap();
    let clicks = plate_clicks(&mut s);
    assert_eq!(clicks.len(), 1);
    assert_eq!(
        (clicks[0].guid, clicks[0].action),
        (key, PlateAction::Interact)
    );
    assert!(clicks[0].scripted);
}

/// `Click`'s argument names the bit (`0x7827b6`, `0x7827e2`, `0x782811`): Middle is 2 and an
/// unknown name 0, and `0x4949f0` acts on 1 and 4 alone (`0x494a15`, `0x494a2c`). The plate's
/// slot calls `0x4949f0` ahead of the button's click (`0x7cb92a`, `0x7cb936`), so a disabled
/// plate, whose `OnClick` `0x779540` never fires (`0x779552`), still selects. A plate an addon
/// registers for a Down click selects on the press: the press calls the same slot (`0x779285`).
#[test]
fn the_plates_slot_selects_on_bits_one_and_four_ahead_of_the_buttons_click() {
    let mut s = vm();
    s.keep_calls();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);
    s.run(
        r#"local p = WorldFrame:GetChildren()
        p:Click("MiddleButton") p:Click("Button4")"#,
    )
    .unwrap();
    assert!(plate_clicks(&mut s).is_empty(), "bits 2 and 0 call nothing");

    s.run(
        r#"local p = WorldFrame:GetChildren()
        FIRED = 0
        p:SetScript("OnClick", function() FIRED = FIRED + 1 end)
        p:Disable() p:Click()"#,
    )
    .unwrap();
    let clicks = plate_clicks(&mut s);
    assert_eq!(clicks.len(), 1, "the disabled plate's slot selects");
    assert_eq!(
        (clicks[0].guid, clicks[0].action),
        (key, PlateAction::Select)
    );
    assert_eq!(
        s.eval::<i64>("return FIRED").unwrap(),
        0,
        "and fires no OnClick"
    );

    s.run(
        r#"local p = WorldFrame:GetChildren()
        p:Enable() p:RegisterForClicks("LeftButtonDown")"#,
    )
    .unwrap();
    s.mouse_move(500.0, 384.0);
    s.mouse_button(500.0, 384.0, "LeftButton", true);
    let clicks = plate_clicks(&mut s);
    assert_eq!(clicks.len(), 1, "the press of a Down registration selects");
    assert!(!clicks[0].scripted);
    s.mouse_button(500.0, 384.0, "LeftButton", false);
    assert!(plate_clicks(&mut s).is_empty(), "and its release does not");
}

/// Entering mouselook turns the mouse off on every plate and leaving turns it back on (`0x60f830`,
/// from `0x483e80` and `0x483e70`), for a turn begun on the world that drags across a plate; a
/// press on a plate never reaches mouselook (`0x7662c0`).
#[test]
fn freelook_hands_the_mouse_back() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.mouse_move(500.0, 384.0);
    assert!(s.hovered_nameplate().is_some());

    s.set_nameplate_mouse(false);
    s.mouse_move(500.0, 384.1);
    assert_eq!(
        s.hovered_nameplate(),
        None,
        "a plate must not hold the pointer while the camera does"
    );

    s.set_nameplate_mouse(true);
    s.mouse_move(500.0, 384.0);
    assert!(
        s.hovered_nameplate().is_some(),
        "and it takes it back on leave"
    );
}

/// The plate's `+0x3c` hit test (`0x7cba30`) refuses the point while a ground-targeted spell is
/// armed (`0x6e48a0() && 0x6e6320() && !0x6e6180()`), so it falls through to the `WorldFrame`.
/// It never touches `[+0xcc]`: `IsMouseEnabled` stays true, unlike under mouselook (`0x60f830`).
#[test]
fn a_ground_target_veto_refuses_the_hit_without_disabling_the_mouse() {
    let mut s = vm();
    s.keep_calls();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.mouse_move(500.0, 384.0);
    assert!(s.hovered_nameplate().is_some(), "the plate takes the mouse");

    s.set_nameplate_hit_test_veto(true);
    s.mouse_move(500.0, 384.1);
    assert_eq!(
        s.hovered_nameplate(),
        None,
        "the reticle must be placeable through a plate"
    );
    // The press falls through too, so the WorldFrame takes the ground cast.
    s.mouse_button(500.0, 384.1, "LeftButton", true);
    s.mouse_button(500.0, 384.1, "LeftButton", false);
    assert!(
        plate_clicks(&mut s).is_empty(),
        "a vetoed plate takes no click either"
    );
    assert_eq!(
        s.eval::<i64>("local p = WorldFrame:GetChildren() return p:IsMouseEnabled()")
            .unwrap(),
        1,
        "the veto refuses the hit test, it does not disable the mouse"
    );

    s.set_nameplate_hit_test_veto(false);
    s.mouse_move(500.0, 384.0);
    assert!(
        s.hovered_nameplate().is_some(),
        "and the plate takes it back when the cast is gone"
    );
}

/// A plate's leave (`0x7cb8b0`) publishes the empty mouseover first (`0x7cb8bf`), whose change
/// requests the fade (`0x492909`), so a window entered from a plate finds the plate's cursor-seated
/// tooltip gone; a hovered plate retired by its unit leaving takes the same leave (`0x764cce`).
#[test]
fn leaving_a_plate_publishes_the_empty_mouseover_before_the_next_enter() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    s.run(
        r#"
        CreateFrame("GameTooltip", "GameTooltip", nil, "TestTooltipTemplate"):Hide()
        Bag = CreateFrame("Button", "Bag")
        Bag:SetPoint("BOTTOMLEFT", 40, 40); Bag:SetWidth(40); Bag:SetHeight(40)
        Bag:EnableMouse(true)
        Bag:SetScript("OnEnter", function() entered_visible = GameTooltip:IsVisible() end)
        "#,
    )
    .unwrap();
    drive(&mut s, std::slice::from_ref(&wolf));
    let hover_plate = |s: &mut UiScript| {
        s.mouse_move(500.0, 384.0);
        assert!(s.publish_world_mouseover(Some(key)), "the plate's enter");
        s.run(r#"GameTooltip:SetOwner(WorldFrame, "ANCHOR_CURSOR"); GameTooltip:SetText("Wolf")"#)
            .unwrap();
    };
    hover_plate(&mut s);
    s.mouse_move(60.0, 60.0);
    assert!(s.eval::<bool>("return entered_visible == nil").unwrap());
    assert_eq!(s.world_mouseover(), None);

    hover_plate(&mut s);
    drive(&mut s, &[]);
    assert_eq!(s.world_mouseover(), None, "the retired plate's leave");
    assert!(!s
        .eval::<bool>("return GameTooltip:IsVisible() == 1")
        .unwrap());
    assert!(s.take_errors().is_empty());
}

/// Freelook's entry disables every plate's mouse through `0x76af50(2)` (`0x60f830`), whose removal
/// tail (`0x764ba0`, flag 0, `0x76af7f`) ends the hovered plate's hover and runs its leave
/// (`0x7cb8b0`): `OnLeave` fires, the mouseover is published empty, and the hover re-picks.
#[test]
fn freelook_ends_a_hovered_plates_hover_through_its_leave() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, std::slice::from_ref(&wolf));
    s.run(
        r#"
        left = 0
        local plate = WorldFrame:GetChildren()
        plate:SetScript("OnLeave", function() left = left + 1 end)
        "#,
    )
    .unwrap();
    s.mouse_move(500.0, 384.0);
    assert!(s.publish_world_mouseover(Some(key)), "the plate's enter");
    s.set_nameplate_mouse(false);
    assert_eq!(
        s.eval::<i64>("return left").unwrap(),
        1,
        "the plate's OnLeave"
    );
    assert_eq!(s.world_mouseover(), None, "published empty");
    assert_eq!(s.hovered_nameplate(), None);
    assert!(s.take_errors().is_empty());
}

fn texture_paths(s: &UiScript) -> Vec<String> {
    s.extract()
        .into_iter()
        .filter_map(|quad| match quad.content {
            crate::script::QuadContent::Texture { path, .. } => path,
            _ => None,
        })
        .collect()
}

/// World-render allocations miss the WORLD batches already emitted (`0x765896`, `0x7658e2`).
#[test]
fn a_new_plate_is_readable_and_clickable_before_its_first_batch() {
    let mut s = vm();
    s.run(
        r#"
        local chrome = CreateFrame("Frame", "Chrome")
        chrome:SetPoint("BOTTOMLEFT", 10, 10)
        chrome:SetWidth(10); chrome:SetHeight(10)
        local art = chrome:CreateTexture()
        art:SetAllPoints(); art:SetTexture("ChromeArt")
        "#,
    )
    .unwrap();
    s.tick(0.0);
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);
    s.run(
        r#"
        local plate = WorldFrame:GetChildren()
        local bar = plate:GetChildren()
        local child = CreateFrame("Frame", nil, bar)
        child:SetAllPoints()
        local art = child:CreateTexture()
        art:SetAllPoints(); art:SetTexture("PlateChildArt")
        "#,
    )
    .unwrap();
    s.resolve();
    assert!(s
        .eval::<bool>(
            r#"
            local plate = WorldFrame:GetChildren()
            local bar = plate:GetChildren()
            local low, high = bar:GetMinMaxValues()
            return plate:IsShown() == 1 and plate:IsMouseEnabled() == 1
                and plate:GetAlpha() == 1 and plate:GetCenter() ~= nil
                and bar:GetValue() == 30 and low == 0 and high == 40
            "#
        )
        .unwrap());
    s.mouse_move(500.0, 384.0);
    assert_eq!(s.hovered_nameplate(), Some(key));
    assert_eq!(texture_paths(&s), ["ChromeArt"]);
    assert_eq!(
        texture_paths(&s),
        ["ChromeArt"],
        "another extraction is not another UI update"
    );

    // A zero elapsed tick still builds the next batch, without an elapsed-time timer.
    s.tick(0.0);
    let paths = texture_paths(&s);
    for path in [
        "Nameplate-Border",
        "UI-TargetingFrame-BarFill",
        "PlateChildArt",
        "ChromeArt",
    ] {
        assert!(paths.iter().any(|p| p.contains(path)), "{path}: {paths:?}");
    }
    assert!(s.take_errors().is_empty());
}

/// The next ordinary `OnUpdate` runs before the new plate's first batch (`0x764340`, `0x764347`).
#[test]
fn an_on_update_scanner_skins_a_plate_before_any_stock_art_draws() {
    let mut s = vm();
    s.run(
        r#"
        updates = 0
        scanner = CreateFrame("Frame")
        scanner:SetScript("OnUpdate", function()
            updates = updates + 1
            for _, plate in ipairs({ WorldFrame:GetChildren() }) do
                if not plate.skinned then
                    plate.skinned = true
                    local border, _, _, level = plate:GetRegions()
                    border:SetTexture("SkinnedBorder")
                    level:Hide()
                    local bar = plate:GetChildren()
                    bar:SetStatusBarTexture("SkinnedFill")
                    bar:SetScript("OnValueChanged", function() health_changed = arg1 end)
                end
            end
        end)
        "#,
    )
    .unwrap();
    s.tick(0.0);
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(texture_paths(&s).is_empty());
    assert_eq!(s.eval::<i64>("return updates").unwrap(), 1);

    s.tick(0.0);
    let paths = texture_paths(&s);
    assert!(paths.iter().any(|p| p == "SkinnedBorder"));
    assert!(paths.iter().any(|p| p == "SkinnedFill"));
    assert!(!paths.iter().any(|p| p.contains("Nameplate-Border")));
    assert!(!paths
        .iter()
        .any(|p| p.contains("UI-TargetingFrame-BarFill")));
    assert_eq!(s.eval::<i64>("return updates").unwrap(), 2);

    // The bar's watcher, inside the health's packet (`0x7cc570`).
    let wolf = plate("Wolf", 20.0, 40.0);
    s.nameplate_health(wolf.key, 20.0, 40.0);
    assert_eq!(s.eval::<i64>("return health_changed").unwrap(), 20);
    assert!(texture_paths(&s).iter().any(|p| p == "SkinnedFill"));
    assert!(s.take_errors().is_empty());
}

/// Pool growth and rebinds enter the next batch without delaying native show/hide handlers.
#[test]
fn growth_and_reuse_wait_one_update_without_delaying_an_existing_plate() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let bear = plate("Bear", 10.0, 90.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    s.tick(0.0);
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    let texts = |s: &UiScript| -> Vec<String> {
        s.extract()
            .into_iter()
            .filter_map(|q| match q.content {
                crate::script::QuadContent::Text { text, .. } => text,
                _ => None,
            })
            .collect()
    };
    assert!(texts(&s).iter().any(|t| t == "Wolf"));
    assert!(!texts(&s).iter().any(|t| t == "Bear"));
    s.tick(0.0);
    assert!(texts(&s).iter().any(|t| t == "Bear"));
    s.run(
        r#"
        pooled = WorldFrame:GetChildren()
        shows = 0; hides = 0
        pooled:SetScript("OnHide", function() hides = hides + 1 end)
        pooled:SetScript("OnShow", function()
            shows = shows + 1
            local border = this:GetRegions()
            border:SetTexture("ReboundBorder")
        end)
        "#,
    )
    .unwrap();
    drive(&mut s, std::slice::from_ref(&bear));
    drive(&mut s, &[bear, plate("Cat", 5.0, 10.0)]);
    assert_eq!(
        s.eval::<(i64, i64, bool)>("return shows, hides, pooled:IsShown() == 1")
            .unwrap(),
        (1, 1, true),
        "pooling fires both native visibility transitions synchronously"
    );
    assert!(!texts(&s).iter().any(|t| t == "Cat"));
    assert!(!texture_paths(&s).iter().any(|p| p == "ReboundBorder"));
    s.tick(0.0);
    assert!(texts(&s).iter().any(|t| t == "Cat"));
    assert!(texture_paths(&s).iter().any(|p| p == "ReboundBorder"));
    assert!(s.take_errors().is_empty());
}

/// Later strata build their batches after the WORLD callback (`0x765896`, `0x7658e2`).
#[test]
fn a_pending_plate_does_not_defer_art_promoted_to_a_later_stratum() {
    let mut s = vm();
    s.tick(0.0);
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"
        local plate = WorldFrame:GetChildren()
        local child = CreateFrame("Frame", nil, plate)
        child:SetAllPoints(); child:SetFrameStrata("HIGH")
        local art = child:CreateTexture()
        art:SetAllPoints(); art:SetTexture("HighChildArt")
        "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(texture_paths(&s), ["HighChildArt"]);

    s.run(r#"WorldFrame:GetChildren():SetFrameStrata("HIGH")"#)
        .unwrap();
    let paths = texture_paths(&s);
    for path in [
        "Nameplate-Border",
        "UI-TargetingFrame-BarFill",
        "HighChildArt",
    ] {
        assert!(paths.iter().any(|p| p.contains(path)), "{path}: {paths:?}");
    }
    assert!(s.take_errors().is_empty());
}

/// A scroll child draws in its ScrollFrame's callback, ignoring its own stratum (`0x78754c`).
#[test]
fn a_pending_plates_scroll_child_uses_the_callback_stratum() {
    let mut s = vm();
    s.tick(0.0);
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"
        local plate = WorldFrame:GetChildren()
        local scroll = CreateFrame("ScrollFrame", nil, plate)
        scroll:SetAllPoints()
        local child = CreateFrame("Frame", nil, scroll)
        child:SetWidth(128); child:SetHeight(32)
        scroll:SetScrollChild(child)
        child:SetFrameStrata("HIGH")
        local art = child:CreateTexture()
        art:SetAllPoints(); art:SetTexture("ScrollChildArt")
        "#,
    )
    .unwrap();
    s.resolve();
    assert!(texture_paths(&s).is_empty());
    s.tick(0.0);
    assert!(texture_paths(&s).iter().any(|p| p == "ScrollChildArt"));
    assert!(s.take_errors().is_empty());
}

/// A plate hidden and re-shown in one world pass keeps the records its batch copied
/// (`0x772fd0`), so a unit taking a drawn plate's slot draws in that frame.
#[test]
fn a_slot_retired_and_retaken_in_one_sync_draws_at_once() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.tick(0.0);
    drive(&mut s, &[plate("Bear", 10.0, 90.0)]);
    let texts: Vec<String> = s
        .extract()
        .into_iter()
        .filter_map(|q| match q.content {
            crate::script::QuadContent::Text { text, .. } => text,
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| t == "Bear"), "{texts:?}");
    assert!(s.take_errors().is_empty());
}

/// The name's and level's `GetFont` for the plate at child `n`, as `nil` or the path.
fn plate_fonts(s: &mut UiScript, n: usize) -> (Option<String>, Option<String>) {
    let read = |s: &mut UiScript, region: &str| {
        s.eval::<Option<String>>(&format!(
            "local _, _, name, level = ({{ WorldFrame:GetChildren() }})[{n}]:GetRegions() \
             local r = {region} return (r:GetFont())"
        ))
        .unwrap()
    };
    (read(s, "name"), read(s, "level"))
}

/// The constructor looks `NAMEPLATE_FONT` up for each FontString (`0x7cb3f9`, `0x7cb49b` →
/// `0x703bf0`) and only then, so a plate built after the global is set takes it, and a plate built
/// before keeps its font when the global changes.
#[test]
fn a_new_plate_takes_the_nameplate_font_global_and_a_built_one_keeps_its_font() {
    let mut s = vm();
    s.run(r#"NAMEPLATE_FONT = "Fonts\\ARIALN.TTF""#).unwrap();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    let arial = Some("Fonts\\ARIALN.TTF".to_string());
    assert_eq!(plate_fonts(&mut s, 1), (arial.clone(), arial.clone()));

    s.run(r#"NAMEPLATE_FONT = "Fonts\\MORPHEUS.TTF""#).unwrap();
    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Bear", 10.0, 90.0)],
    );
    let morph = Some("Fonts\\MORPHEUS.TTF".to_string());
    assert_eq!(plate_fonts(&mut s, 1), (arial.clone(), arial));
    assert_eq!(plate_fonts(&mut s, 2), (morph.clone(), morph));
    assert!(s.take_errors().is_empty());
}

/// The lookup answers the global's text for a string or a number (`lua_isstring` `0x6f3510`,
/// `lua_tostring` `0x6f3690`) and "" for anything else; `SetFont` rejects the empty path
/// (`0x44d05c`), so such a plate's FontStrings get no font.
#[test]
fn a_missing_or_non_string_nameplate_font_leaves_the_plate_strings_without_a_font() {
    for (setup, want) in [
        ("", None),
        ("NAMEPLATE_FONT = nil", None),
        (r#"NAMEPLATE_FONT = """#, None),
        ("NAMEPLATE_FONT = true", None),
        ("NAMEPLATE_FONT = {}", None),
        ("NAMEPLATE_FONT = function() end", None),
        ("NAMEPLATE_FONT = 12", Some("12")),
    ] {
        let mut s = vm();
        s.run("NAMEPLATE_FONT = nil").unwrap();
        s.run(setup).unwrap();
        drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
        let want = want.map(str::to_string);
        assert_eq!(plate_fonts(&mut s, 1), (want.clone(), want), "{setup:?}");
    }
}

/// The lookup is a `lua_gettable` on the globals (`0x704373`), so an `_G` `__index` runs inside
/// it and may call any verb, the Model's included: strict-mode and global-tracking addons do. The
/// lookup is made for a new plate only, and outside the Model's borrow.
#[test]
fn a_global_index_metamethod_may_touch_the_model_during_a_plates_font_lookup() {
    let mut s = vm();
    s.run(
        r#"NAMEPLATE_FONT = nil
           hits = 0
           setmetatable(getfenv(0), { __index = function(t, k)
               if k == "NAMEPLATE_FONT" then
                   hits = hits + 1
                   CreateFrame("Frame", nil, UIParent):SetWidth(UIParent:GetWidth())
               end
               return nil
           end })"#,
    )
    .unwrap();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert_eq!(s.eval::<i64>("return hits").unwrap(), 2, "name and level");
    // A built plate is not looked up again, and a retaken slot is not a new plate.
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    drive(&mut s, &[plate("Bear", 10.0, 90.0)]);
    assert_eq!(s.eval::<i64>("return hits").unwrap(), 2);
    drive(
        &mut s,
        &[plate("Bear", 10.0, 90.0), plate("Wolf", 30.0, 40.0)],
    );
    assert_eq!(s.eval::<i64>("return hits").unwrap(), 4);
    assert!(s.take_errors().is_empty());
}

/// The fill is a bar texture like any other (`0x7cb329` → `0x783140`), so it cuts its drawn rect
/// to the health: 40, 20 and 10 of 40 draw it whole, half and a quarter as wide.
#[test]
fn the_plates_fill_shrinks_with_health() {
    use crate::script::QuadContent;
    let mut s = vm();
    let fill_width = |s: &mut UiScript| {
        s.extract()
            .iter()
            .find_map(|q| match &q.content {
                QuadContent::Texture { path: Some(p), .. } if p.contains("BarFill") => {
                    q.rect.map(|r| r.right - r.left)
                }
                _ => None,
            })
            .expect("a drawn fill")
    };
    drive(&mut s, &[plate("Wolf", 40.0, 40.0)]);
    s.tick(0.0);
    assert!(s
        .eval::<bool>(
            "return WorldFrame:GetChildren():GetChildren():GetStatusBarTexture()\
             :GetTexCoordModifiesRect() == 1"
        )
        .unwrap());
    let whole = fill_width(&mut s);
    assert!(whole > 0.0);
    let wolf = plate("Wolf", 40.0, 40.0).key;
    for (health, part) in [(20.0, 0.5), (10.0, 0.25)] {
        s.nameplate_health(wolf, health, 40.0);
        s.tick(0.0);
        crate::assert_near!(fill_width(&mut s), whole * part);
    }
}

/// The name's `GetTextColor()` as a plate addon reads it: `r,g,b` rounded to bytes.
fn name_colour(s: &mut UiScript) -> (u8, u8, u8) {
    let [r, g, b] = ["r", "g", "b"].map(|c| {
        s.eval::<f64>(&format!(
            "local _, _, name = WorldFrame:GetChildren():GetRegions() \
             local r, g, b = name:GetTextColor() return {c}"
        ))
        .unwrap()
    });
    let byte = |c: f64| (c * 255.0).round() as u8;
    (byte(r), byte(g), byte(b))
}

/// `FlashNamePlate` (`0x6122e0` → `0x7cba70`) sets the timer `+0x514` to 5000 ms and the name to
/// `0xffff0000`; the plate's update (`0x7cb950`) takes `ftol(elapsed * 1000)` off it and, at 0 or
/// less, restores white, or yellow while the glow shows. Hover moves (`0x7cb850`, `0x7cb8b0`)
/// change the colour only with the timer at 0 or less, and a bind starts it at 0 (`0x7cb80e`).
#[test]
fn a_flashed_plate_reads_red_for_five_seconds_then_its_resting_colour() {
    const WHITE: (u8, u8, u8) = (255, 255, 255);
    const RED: (u8, u8, u8) = (255, 0, 0);
    const YELLOW: (u8, u8, u8) = (255, 255, 0);
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    s.tick(0.0);
    assert_eq!(name_colour(&mut s), WHITE);

    // A unit with no plate flashes nothing.
    s.flash_nameplate(wolf.key + 1);
    assert_eq!(name_colour(&mut s), WHITE);

    s.flash_nameplate(wolf.key);
    assert_eq!(name_colour(&mut s), RED);
    s.tick(2.0);
    assert_eq!(name_colour(&mut s), RED, "3000 ms left");

    // The hover does not touch the name while the timer is above 0.
    let mut hovered = wolf.clone();
    hovered.hovered = true;
    drive(&mut s, &[hovered.clone()]);
    assert_eq!(name_colour(&mut s), RED, "enter keeps the flash");
    drive(&mut s, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&mut s), RED, "leave keeps the flash");

    // A second hit rearms the whole 5 s.
    s.flash_nameplate(wolf.key);
    s.tick(4.9);
    assert_eq!(name_colour(&mut s), RED, "100 ms left");
    s.tick(0.1);
    assert_eq!(name_colour(&mut s), WHITE, "the timer ran out unhovered");

    // Expiring under the pointer restores yellow, the glow being shown.
    drive(&mut s, &[hovered.clone()]);
    assert_eq!(name_colour(&mut s), YELLOW, "the hover works again at rest");
    s.flash_nameplate(wolf.key);
    s.tick(5.0);
    assert_eq!(name_colour(&mut s), YELLOW);

    // A bind clears a running flash: the plate returns for another unit.
    s.flash_nameplate(wolf.key);
    drive(&mut s, &[]);
    drive(&mut s, &[plate("Bear", 10.0, 90.0)]);
    s.tick(0.0);
    assert_eq!(name_colour(&mut s), WHITE);
    s.tick(1.0);
    assert_eq!(name_colour(&mut s), WHITE);
}

/// A plate's HIGHLIGHT layer is its Button's (`0x7cb8a5` → `0x779490`, `0x7cb8ff` → `0x7794e0`):
/// on under the hover, held by `LockHighlight` past the leave, and off on a disabled plate.
#[test]
fn a_plates_highlight_layer_is_its_buttons() {
    use crate::script::QuadContent;
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    s.tick(0.0);
    s.run(
        r#"P = WorldFrame:GetChildren()
           local t = P:CreateTexture(nil, "HIGHLIGHT")
           t:SetAllPoints(P) t:SetTexture("Interface\\Own.blp")"#,
    )
    .unwrap();
    // One app frame: the walk, then the drive with the hover it left.
    let lit_at = |s: &mut UiScript, (x, y): (f32, f32)| {
        s.mouse_move(x, y);
        let mut p = wolf.clone();
        p.hovered = s.hovered_nameplate() == Some(p.key);
        drive(s, &[p]);
        s.extract().iter().any(|q| {
            matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p.contains("Own"))
        })
    };
    let (on, off) = ((500.0, 384.0), (50.0, 50.0));

    assert!(!lit_at(&mut s, off), "not hovered");
    assert!(lit_at(&mut s, on), "hovered");
    assert!(!lit_at(&mut s, off), "left");
    s.run("P:LockHighlight()").unwrap();
    assert!(lit_at(&mut s, on), "locked, hovered");
    assert!(lit_at(&mut s, off), "locked, left");
    s.run("P:UnlockHighlight() P:Disable()").unwrap();
    assert!(!lit_at(&mut s, on), "disabled, hovered");
}

/// The plate's update is its own virtual (`0x7cb950`), run in whatever strata a script puts it.
#[test]
fn a_flash_runs_out_on_a_plate_moved_to_another_strata() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    s.tick(0.0);
    s.eval::<bool>("WorldFrame:GetChildren():SetFrameStrata('HIGH') return true")
        .unwrap();
    s.flash_nameplate(wolf.key);
    assert_eq!(name_colour(&mut s), (255, 0, 0));
    s.tick(5.0);
    assert_eq!(name_colour(&mut s), (255, 255, 255));
}
