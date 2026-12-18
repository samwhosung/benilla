//! The world-map bindings: catalog and feed pushes, the engine-owned selection, and the
//! `WORLD_MAP_UPDATE` the setter fires.

use super::common::script;
use crate::script::*;

/// A two-continent catalog shaped like the real one: Kalimdor first, since the push order defines
/// every Lua-visible index, with the real disjoint sheet rects. The sparse EK grid marks the real
/// Goldshire cell (12735 in `Azeroth.zmp`) as zone 1.
fn push_catalog(s: &mut UiScript) {
    let mut ek_grid = vec![0u16; 128 * 128];
    ek_grid[12735] = 1;
    // Cell 8801 is where (0.5, 0.5) lands through Elwynn's own loc rect: the Stormwind City peer,
    // which a click on the Elwynn map drills into (`0x4a67a0`).
    ek_grid[8801] = 2;
    // Cell 9060, where (0.82, 0.82) lands: Elwynn itself, which the zone-level hover never names.
    ek_grid[9060] = 1;
    s.set_world_map_catalog(vec![
        WorldMapContinentView {
            name: "Kalimdor".into(),
            map_file: "Kalimdor".into(),
            world_rect: (0.08882, 0.07910, 0.40020, 0.86952),
            loc_rect: (17066.6, -19733.2, 12799.9, -11733.3),
            sheet: Some(WorldMapSheetRow {
                tiles: (23, 48, 9, 52),
                offset: (-19.0, -0.322_498),
                scale: 0.75,
            }),
            zone_grid: Vec::new(),
            zones: vec![
                WorldMapZoneView {
                    name: "Durotar".into(),
                    area_id: 14,
                    map_file: "Durotar".into(),
                    loc_rect: (-1800.0, -6800.0, -3800.0, -8500.0),
                    overlays: Vec::new(),
                },
                WorldMapZoneView {
                    name: "The Barrens".into(),
                    area_id: 17,
                    map_file: "Barrens".into(),
                    loc_rect: (-1000.0, -11000.0, -5500.0, -17000.0),
                    overlays: Vec::new(),
                },
            ],
        },
        WorldMapContinentView {
            name: "Eastern Kingdoms".into(),
            map_file: "Azeroth".into(),
            world_rect: (0.62375, 0.02695, 0.92315, 0.87126),
            loc_rect: (16000.0, -19199.9, 7466.6, -16000.0),
            sheet: Some(WorldMapSheetRow {
                tiles: (23, 47, 15, 61),
                offset: (14.5, -7.0),
                scale: 0.75,
            }),
            zone_grid: ek_grid,
            zones: vec![
                WorldMapZoneView {
                    name: "Elwynn Forest".into(),
                    area_id: 12,
                    map_file: "Elwynn".into(),
                    // Synthetic, inside EK's rect: w=2000, h=1500, for round highlight coords.
                    loc_rect: (-8000.0, -10000.0, -400.0, -1900.0),
                    // Northshire (bit 125) and Goldshire (124) carry the real exploreFlags; hit
                    // rects are (top, left, bottom, right) in px of 1002×668. The first row's area
                    // is unresolvable (bit 126) and overlaps Northshire: the hover walks past it.
                    overlays: vec![
                        WorldMapOverlayView {
                            texture: "Interface\\WorldMap\\Elwynn\\STONECAIRNLAKE".into(),
                            width: 128,
                            height: 128,
                            offset_x: 450,
                            offset_y: 300,
                            explore_bits: vec![126],
                            hit_rect: (300, 450, 400, 560),
                            area_name: None,
                        },
                        WorldMapOverlayView {
                            texture: "Interface\\WorldMap\\Elwynn\\NORTHSHIREVALLEY".into(),
                            width: 200,
                            height: 176,
                            offset_x: 490,
                            offset_y: 200,
                            explore_bits: vec![125],
                            hit_rect: (200, 490, 376, 690),
                            area_name: Some("Northshire Valley".into()),
                        },
                        WorldMapOverlayView {
                            texture: "Interface\\WorldMap\\Elwynn\\GOLDSHIRE".into(),
                            width: 172,
                            height: 128,
                            offset_x: 380,
                            offset_y: 320,
                            explore_bits: vec![124],
                            hit_rect: (400, 300, 520, 460),
                            area_name: Some("Goldshire".into()),
                        },
                    ],
                },
                // A city peer of Elwynn, which the reference treats as a zone (`0x4a67a0`).
                WorldMapZoneView {
                    name: "Stormwind City".into(),
                    area_id: 1519,
                    map_file: "StormwindCity".into(),
                    loc_rect: (-8200.0, -8900.0, -400.0, -1100.0),
                    overlays: Vec::new(),
                },
            ],
        },
    ]);
}

/// The orphan list, `0x4a5d00`'s third array: in 1.12 exactly the three battlegrounds, with their
/// real row, map and area ids and art folders, in `WorldMapArea.dbc` file order (no sort). Alterac
/// Valley carries one of its real `WorldMapOverlay` rows (AreaBit 954); WSG and AB have none.
fn push_direct_areas(s: &mut UiScript) {
    let row = |name: &str, area_id: u32, folder: &str, overlays: Vec<WorldMapOverlayView>| {
        WorldMapZoneView {
            name: name.into(),
            area_id,
            map_file: folder.into(),
            // A synthetic rect: the app owns every projection, so nothing here reads it.
            loc_rect: (1500.0, 500.0, 1600.0, 600.0),
            overlays,
        }
    };
    s.set_world_map_direct_areas(vec![
        (
            401,
            row(
                "Alterac Valley",
                2597,
                "AlteracValley",
                vec![WorldMapOverlayView {
                    texture: "Interface\\WorldMap\\AlteracValley\\DUNBALDAR".into(),
                    width: 128,
                    height: 128,
                    offset_x: 300,
                    offset_y: 200,
                    explore_bits: vec![954],
                    hit_rect: (200, 300, 328, 428),
                    area_name: Some("Dun Baldar".into()),
                }],
            ),
        ),
        (443, row("Warsong Gulch", 3277, "WarsongGulch", Vec::new())),
        (461, row("Arathi Basin", 3358, "ArathiBasin", Vec::new())),
    ]);
}

/// The direct-area selection (`[0x845074]`) is a third state: inside Warsong Gulch the reference
/// selects `(continent = -2, direct = WorldMapArea 443)`, and `GetMapInfo()` answers the art
/// folder `Blizzard_BattlefieldMinimap.lua:83` needs before it draws.
#[test]
fn a_direct_area_is_the_third_selection_state() {
    let mut s = script();
    push_catalog(&mut s);
    push_direct_areas(&mut s);

    // In Warsong Gulch `0x4a6650`'s continent loop misses (map 489 is no continent's) and the
    // orphan loop selects the row's own id.
    s.set_world_map_feed(None, Some((0.5, 0.5)), Some(0.0));
    s.set_world_map_player_direct_area(Some(443));
    s.run("SetMapToCurrentZone()").unwrap();

    assert_eq!(
        s.eval::<(String, i64, i64)>(
            "return GetMapInfo(), GetCurrentMapContinent(), GetCurrentMapZone()"
        )
        .unwrap(),
        ("WarsongGulch".into(), -1, 0),
        "the ART FOLDER (not the localized \"Warsong Gulch\"), continent -2 + 1, zone -1 + 1"
    );
    assert_eq!(
        s.eval::<(i64, i64)>("local n, h, hpot = GetMapInfo() return h, hpot")
            .unwrap(),
        (0, 0),
        "slots 2/3 are 0 on every instance map: WorldMapContinent.dbc ships only mapIDs 0 and 1"
    );
    assert!(
        s.eval::<bool>("local t = { GetMapZones(GetCurrentMapContinent()) } return t[1] == nil")
            .unwrap(),
        "GetMapZones(-1) takes the unsigned-bound exit — the dropdown that could write a bogus \
         row id has no entries to fire from"
    );

    // Hover and click are refused: a battleground has no `.zmp` bitmap (`0x4a6ec0`, `0x4a7620`,
    // `0x4a7540` each test `-2`), and the world sheet's walk must not run on `continent == 0`.
    assert!(s
        .eval::<Option<String>>("return UpdateMapHighlight(0.5, 0.5)")
        .unwrap()
        .is_none());
    s.run("ProcessMapClick(0.72, 0.63)").unwrap(); // EK land, were this the world sheet
    assert_eq!(
        s.eval::<(String, i64)>("return GetMapInfo(), GetCurrentMapContinent()")
            .unwrap(),
        ("WarsongGulch".into(), -1),
        "a click cannot drill off an instance map"
    );

    // All five of the reference's refresh sites re-pass `direct != -1 ? direct : zone`
    // (`0x48f9f6`, `0x4a6460`, `0x6d93d8`, `0x6d9a17`, `0x6dac72`); passing the zone alone would
    // drop an instance map to the world view on the next refresh.
    s.set_world_map_explored(vec![u32::MAX; 64]);
    s.set_world_map_landmark_sources(Vec::new());
    s.run("SetMapToCurrentZone()").unwrap();
    s.sync_world_map_to_player_zone(0, 0, Some(443));
    assert_eq!(
        s.eval::<(String, i64)>("return GetMapInfo(), GetCurrentMapContinent()")
            .unwrap(),
        ("WarsongGulch".into(), -1),
        "a refresh re-selects the DIRECT cell, never the (0, 0) pair beside it"
    );

    // Selecting a continent or zone clears the direct cell: `0x4a67a0`'s other legs all reach
    // `0x4a67ea`, which writes -1 to `[0x845074]`; only `ecx == -2` jumps past it.
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(
        s.eval::<(String, i64, i64)>(
            "return GetMapInfo(), GetCurrentMapContinent(), GetCurrentMapZone()"
        )
        .unwrap(),
        ("Elwynn".into(), 2, 1),
        "the instance map does not shadow later navigation"
    );

    // The stock zoom-out button off a battleground map: `GetCurrentMapZone()` is 0 there, so its
    // `else` arm runs `SetMapZoom(0)`, the world view (`WorldMapFrame.lua:257`).
    s.run("SetMapToCurrentZone()").unwrap();
    s.run("SetMapZoom(0)").unwrap();
    assert_eq!(
        s.eval::<(Option<String>, i64)>("return GetMapInfo(), GetCurrentMapContinent()")
            .unwrap(),
        (None, 0),
        "zooming out of an instance map lands on the world sheet"
    );
}

/// An instance map's overlays, keyed by the direct area, pass the zone's explored-bit gate
/// (`0x4a67a0`'s overlay half, `0x4a6b10` to `0x4a6b3d`), with no free reveal for a battleground.
#[test]
fn an_instance_map_reveals_its_overlays_under_the_zone_gate() {
    let mut s = script();
    push_catalog(&mut s);
    push_direct_areas(&mut s);

    s.set_world_map_player_direct_area(Some(401));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(
        s.eval::<i64>("return GetNumMapOverlays()").unwrap(),
        0,
        "nothing explored — the gate applies exactly as on a zone map"
    );

    // AreaBit 954 = word 29, bit 26.
    let mut explored = vec![0u32; 64];
    explored[29] = 1 << 26;
    s.set_world_map_explored(explored);
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 1);
    assert_eq!(
        s.eval::<String>("return GetMapOverlayInfo(1)").unwrap(),
        "Interface\\WorldMap\\AlteracValley\\DUNBALDAR"
    );

    // Warsong Gulch keys no `WorldMapOverlay` rows, so even fully explored it shows none.
    s.set_world_map_player_direct_area(Some(443));
    s.run("SetMapToCurrentZone()").unwrap();
    s.set_world_map_explored(vec![u32::MAX; 64]);
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 0);
}

/// Lists come from the catalog, `SetMapZoom` reads back in the same call stack as the reference's
/// dropdown expects, arguments clamp, and `GetMapInfo` names the art folder (nil at world level).
#[test]
fn worldmap_navigation_and_map_info() {
    let mut s = script();
    push_catalog(&mut s);

    s.run(
        r#"
        conts = { GetMapContinents() }
        kalimdor_zones = { GetMapZones(1) }
    "#,
    )
    .unwrap();
    assert_eq!(
        s.eval::<(String, String)>("return conts[1], conts[2]")
            .unwrap(),
        ("Kalimdor".into(), "Eastern Kingdoms".into()),
        "display names are the Map.dbc localized ones, not the art folders"
    );
    assert_eq!(
        s.eval::<(String, String)>("return kalimdor_zones[1], kalimdor_zones[2]")
            .unwrap(),
        ("Durotar".into(), "The Barrens".into())
    );

    assert_eq!(
        s.eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap(),
        (0, 0)
    );
    assert!(s.eval::<bool>("return GetMapInfo() == nil").unwrap());

    s.run("SetMapZoom(2)").unwrap();
    assert_eq!(
        s.eval::<(i64, i64, String)>(
            "return GetCurrentMapContinent(), GetCurrentMapZone(), GetMapInfo()"
        )
        .unwrap(),
        (2, 0, "Azeroth".into())
    );
    s.run("SetMapZoom(1, 2)").unwrap();
    assert_eq!(
        s.eval::<String>("return GetMapInfo()").unwrap(),
        "Barrens",
        "a zone selection names the ZONE's art folder"
    );

    s.run("SetMapZoom(9, 9)").unwrap();
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap(),
        (2, 2),
        "continent clamps to the catalog, zone to that continent's list (EK has 2 zones)"
    );
}

/// `GetMapInfo`'s second value is `ftol(H * 1002 / W)` (`0x4a6d50`), the span the
/// `WorldMapContinent` tile counts at continent level and the loc rect at zone level; the third
/// rounds its low byte up to a power of two (`0x4a7e69`). The world sheet answers 0, 0.
#[test]
fn get_map_info_answers_the_texture_height_and_its_power_of_two_round() {
    let mut s = script();
    push_catalog(&mut s);
    let info = |s: &UiScript| {
        s.eval::<(i64, i64)>("local _, h, p = GetMapInfo() return h, p")
            .unwrap()
    };
    assert_eq!(info(&s), (0, 0), "the world sheet");
    // Kalimdor's tiles are 26 wide and 44 high: 1695, low byte 159 rounds to 256.
    s.run("SetMapZoom(1)").unwrap();
    assert_eq!(info(&s), (1695, 1792));
    // Eastern Kingdoms: 25 by 47 tiles, 1883, low byte 91 rounds to 128.
    s.run("SetMapZoom(2)").unwrap();
    assert_eq!(info(&s), (1883, 1920));
    // Durotar: a 5000 by 4700 rect, 941, low byte 173 rounds to 256.
    s.run("SetMapZoom(1, 1)").unwrap();
    assert_eq!(info(&s), (941, 1024));
    // The Barrens: 10000 by 11500, 1152, whose low byte 128 is a power of two already.
    s.run("SetMapZoom(1, 2)").unwrap();
    assert_eq!(info(&s), (1152, 1152));
}

/// A host answering `GetPlayerMapPosition`'s read of a unit (`0x4a7870`) from `at`, and, while
/// `party1` names one, the group's first party row and membership.
#[derive(Default)]
struct Lent {
    at: std::collections::HashMap<u64, UnitMapPosition>,
    party1: Option<u64>,
}

impl CallHost for Lent {
    fn apply(&mut self, _: &mut UiScript, _: ScriptCall) -> Option<CallTail> {
        None
    }
    fn read_live(&mut self, ask: &mut crate::script::live::LiveAsk<'_>) -> bool {
        let party1 = self.party1;
        ask.answer(|q: &UnitMapPositionQuery| Some(self.at.get(&q.0).copied()))
            || ask.answer(|q: &RowQuery| {
                let member = party1.filter(|_| q.0 == UnitBase::Party(0))?;
                Some(GroupRow {
                    member,
                    pet_record: 0,
                })
            })
            || ask.answer(|q: &MemberQuery| {
                party1.map(|m| Membership {
                    party: q.0 == m,
                    raid: false,
                    rank: None,
                })
            })
    }
}

/// A world position on map 0, which the test projection below reads as its own UV.
fn on_ours(x: f32, y: f32) -> UnitMapPosition {
    UnitMapPosition { map: 0, x, y }
}

/// A projection that reads a position on map 0 as its own UV and is off the map elsewhere.
fn project_map_zero(s: &mut UiScript) {
    s.set_world_loc_projector(Box::new(|_, map, x, y| (map == 0).then_some((x, y))));
}

/// `SetMapToCurrentZone` lands on the app-fed player zone, and `GetPlayerMapPosition` reads the
/// player, `party1..4` and the raid rows through the lent host, by the token's guid (`0x4a8658` →
/// `0x515970`): any case, a `target` that names a member, and "Unknown unit name" for a token the
/// resolver does not know. A string or number is required (`0x4a861e`).
#[test]
fn worldmap_current_zone_and_player_feed() {
    let mut s = script();
    push_catalog(&mut s);
    project_map_zero(&mut s);
    s.set_unit_guids(&crate::script::UnitGuids {
        player: 1,
        target: 10,
        party: [10, 11, 0, 0],
        raid: vec![20, 1],
        ..Default::default()
    });

    s.set_world_map_feed(Some((1, 2)), Some((0.25, 0.75)), Some(1.5));
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap(),
        (1, 2)
    );
    let mut host = Lent {
        at: [
            (1, on_ours(0.25, 0.75)),
            (10, on_ours(0.1, 0.2)),
            (20, on_ours(0.3, 0.4)),
            // A member on another map, as off the displayed one as nobody.
            (
                11,
                UnitMapPosition {
                    map: 1,
                    x: 0.5,
                    y: 0.5,
                },
            ),
        ]
        .into(),
        party1: None,
    };
    s.hosted(&mut host, |s| {
        let near = |token: &str, want: (f64, f64)| {
            let (x, y) = s
                .eval::<(f64, f64)>(&format!(r#"return GetPlayerMapPosition("{token}")"#))
                .unwrap();
            assert!(
                (x - want.0).abs() < 1e-6 && (y - want.1).abs() < 1e-6,
                "{token}: {x},{y}"
            );
        };
        near("player", (0.25, 0.75));
        near("Player", (0.25, 0.75));
        near("party1", (0.1, 0.2));
        near("PARTY1", (0.1, 0.2));
        near("target", (0.1, 0.2));
        near("raid1", (0.3, 0.4));
        near("raid2", (0.25, 0.75));
        for token in ["party2", "party5", "party0", "raid3", "pet", "mouseover"] {
            near(token, (0.0, 0.0));
        }
    });
    // With no host to ask, the player reads the frame's projection and a member nothing.
    assert_eq!(
        s.eval::<(f64, f64, f64, f64)>(
            r#"local x, y = GetPlayerMapPosition("player")
            local px, py = GetPlayerMapPosition("party1")
            return x, y, px, py"#
        )
        .unwrap(),
        (0.25, 0.75, 0.0, 0.0)
    );
    for (call, want) in [
        (
            r#"GetPlayerMapPosition("nonsense")"#,
            "Unknown unit name: nonsense",
        ),
        (
            "GetPlayerMapPosition()",
            r#"Usage: GetPlayerMapPosition("player")"#,
        ),
        (
            "GetPlayerMapPosition(nil)",
            r#"Usage: GetPlayerMapPosition("player")"#,
        ),
    ] {
        let err = s.run(call).unwrap_err().to_string();
        assert!(err.contains(want), "{call}: {err}");
    }

    // No feed → the world sheet (never an error).
    s.set_world_map_feed(None, None, None);
    s.run("SetMapToCurrentZone()").unwrap();
    assert_eq!(s.eval::<i64>("return GetCurrentMapContinent()").unwrap(), 0);
}

/// With a host lent, `GetPlayerMapPosition` tests the guid's membership at the call (`0x4a8675` →
/// `0x4e7f70`) and reads its position by guid (`0x4a8698` → `0x4a7870`): here `party1` is the
/// member a list just seated, whom the stand-in's party table does not hold.
#[test]
fn a_member_the_live_roster_holds_reads_its_position_by_guid() {
    let mut s = script();
    push_catalog(&mut s);
    project_map_zero(&mut s);
    s.set_unit_guids(&crate::script::UnitGuids {
        player: 1,
        party: [10, 0, 0, 0],
        ..Default::default()
    });
    s.set_world_map_feed(Some((1, 2)), Some((0.25, 0.75)), Some(0.0));
    let mut host = Lent {
        at: [(10, on_ours(0.1, 0.2)), (12, on_ours(0.6, 0.7))].into(),
        party1: Some(12),
    };
    let (x, y) = s.hosted(&mut host, |s| {
        s.eval::<(f64, f64)>(r#"return GetPlayerMapPosition("party1")"#)
            .unwrap()
    });
    assert!((x - 0.6).abs() < 1e-6 && (y - 0.7).abs() < 1e-6, "{x},{y}");
}

/// The engine moves the selection with no Lua in the loop: the reference's second writer of
/// `[0x84506c]`/`[0x845070]` is `0x494780`'s `old == 0` call to the resolver `0x4a6650`, whose
/// every exit ends in the `SetMap` setter `0x4a67a0`.
#[test]
fn the_engine_can_select_a_zone_with_no_lua_call() {
    let mut s = script();
    push_catalog(&mut s);

    assert_eq!(
        s.eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap(),
        (0, 0)
    );

    s.sync_world_map_to_player_zone(1, 2, None);

    assert_eq!(
        s.eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap(),
        (1, 2),
        "the engine's own SetMap is what Lua reads back"
    );
    // The whole selection moved: `GetMapInfo` names the zone sheet `WorldMapFrame_Update` loads.
    assert!(
        s.eval::<Option<String>>("return GetMapInfo()")
            .unwrap()
            .is_some(),
        "a selected zone names its map file; the world level is the nil that mis-scales"
    );

    // It clamps through the same tail as the Lua verbs (`0x4a67a0` range-checks the zone).
    s.sync_world_map_to_player_zone(99, 99, None);
    let (c, _) = s
        .eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
        .unwrap();
    assert!(c > 0, "clamped into the catalog, never past it");
}

/// A world-level `ProcessMapClick` picks the continent whose sheet rect contains it (`0x4a7100`,
/// the real rects being disjoint); continent-level clicks and hovers resolve through the zone grid
/// (`0x4a6ec0`).
#[test]
fn worldmap_click_containment_and_zone_grid() {
    let mut s = script();
    push_catalog(&mut s);

    // Mid-Kalimdor on the world sheet.
    s.run("ProcessMapClick(0.25, 0.45)").unwrap();
    assert_eq!(s.eval::<i64>("return GetCurrentMapContinent()").unwrap(), 1);

    // Kalimdor ships no grid in this fixture: continent-level clicks are inert.
    s.run("ProcessMapClick(0.5, 0.5)").unwrap();
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap(),
        (1, 0)
    );

    // Back at the world level, EK land picks continent 2.
    s.run("SetMapZoom(0)").unwrap();
    s.run("ProcessMapClick(0.72, 0.63)").unwrap();
    assert_eq!(s.eval::<i64>("return GetCurrentMapContinent()").unwrap(), 2);

    // Continent level: Goldshire's uv lands on cell 12735, zone 1, which lights up with its name,
    // file name and six geometry values (`0x4a8494`) against its loc rect in the continent:
    // cont_w=35199.9, cont_h=23466.6; w=2000, h=1500.
    let (name, file, tpx, tpy, tx, ty, sx, sy) = s
        .eval::<(String, String, f64, f64, f64, f64, f64, f64)>(
            "return UpdateMapHighlight(0.452843, 0.720880)",
        )
        .unwrap();
    assert_eq!(name, "Elwynn Forest");
    assert_eq!(
        file, "Elwynn",
        "fileName = the zone art folder → <file>Highlight"
    );
    assert_eq!(
        tpx, 1.0,
        "continent-branch texPercentageX is the constant 1.0"
    );
    assert!(
        (tpy - 0.75).abs() < 1e-6,
        "texPercentageY = dim/potdim = 96/128 = 0.75, got {tpy}"
    );
    assert!(
        (tx - 2000.0 / 35199.9).abs() < 1e-4,
        "textureX = w/contW, got {tx}"
    );
    assert!(
        (ty - 1500.0 / 23466.6).abs() < 1e-4,
        "textureY = h/contH, got {ty}"
    );
    assert!(
        (sx - 24000.0 / 35199.9).abs() < 1e-4,
        "scrollChildX = (contX0-zoneX0)/contW, got {sx}"
    );
    assert!(
        (sy - 7866.6 / 23466.6).abs() < 1e-4,
        "scrollChildY = (contY0-zoneY0)/contH, got {sy}"
    );
    // Ocean at continent level: off the grid → the nil/zero tail (frame hides the quad).
    assert!(s
        .eval::<Option<String>>("return UpdateMapHighlight(0.99, 0.01)")
        .unwrap()
        .is_none());
    s.run("ProcessMapClick(0.452843, 0.720880)").unwrap();
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap(),
        (2, 1),
        "the grid click drills into the zone"
    );

    // At zone level a click through Elwynn's own rect lands on cell 8801, the Stormwind City peer,
    // and drills in: `0x4a75c9` runs continent- and zone-level clicks alike, windowed differently.
    s.run("ProcessMapClick(0.5, 0.5)").unwrap();
    assert_eq!(
        s.eval::<(i64, i64)>("return GetCurrentMapContinent(), GetCurrentMapZone()")
            .unwrap(),
        (2, 2),
        "a zone-level click on a city footprint drills into the city"
    );

    // Open ocean at the world level: outside both rects, no selection change.
    s.run("SetMapZoom(0)").unwrap();
    s.run("ProcessMapClick(0.01, 0.99)").unwrap();
    assert_eq!(s.eval::<i64>("return GetCurrentMapContinent()").unwrap(), 0);
}

/// At world level `UpdateMapHighlight` lights the continent under the cursor (`0x4a7639`,
/// `0x4a83b9`): its `Map.dbc` name, its art folder for `<file>\<file>Highlight`, the texture's
/// share on each axis from the `WorldMapContinent` tile counts (the longer axis whole), and the
/// quad over its sheet rect from that row: Kalimdor's 26 by 44 tiles at scale 0.75 from
/// (5.5625, 3.302502) sheet tiles, the Eastern Kingdoms' 25 by 47 from (39.0625, 1.125).
#[test]
fn worldmap_world_level_hover_lights_the_continent() {
    let mut s = script();
    push_catalog(&mut s);
    assert_eq!(s.eval::<i64>("return GetCurrentMapContinent()").unwrap(), 0);

    type Answer = (Option<String>, Option<String>, f64, f64, f64, f64, f64, f64);
    let hover = |s: &mut UiScript, x: f32, y: f32| {
        s.eval::<Answer>(&format!("return UpdateMapHighlight({x}, {y})"))
            .unwrap()
    };
    let close = |got: Answer, want: (&str, &str, [f64; 6])| {
        assert_eq!(got.0.as_deref(), Some(want.0));
        assert_eq!(got.1.as_deref(), Some(want.1));
        let nums = [got.2, got.3, got.4, got.5, got.6, got.7];
        for (i, (g, w)) in nums.iter().zip(want.2).enumerate() {
            assert!(
                (g - w).abs() < 1e-6,
                "value {} of {}: {g} vs {w}",
                i + 3,
                want.0
            );
        }
    };

    close(
        hover(&mut s, 0.25, 0.45),
        (
            "Kalimdor",
            "Kalimdor",
            [
                26.0 / 44.0,
                1.0,
                19.5 / 62.625,
                33.0 / 41.75,
                5.5625 / 62.625,
                3.302_502 / 41.75,
            ],
        ),
    );
    close(
        hover(&mut s, 0.72, 0.63),
        (
            "Eastern Kingdoms",
            "Azeroth",
            [
                25.0 / 47.0,
                1.0,
                18.75 / 62.625,
                35.25 / 41.75,
                39.0625 / 62.625,
                1.125 / 41.75,
            ],
        ),
    );
    // The open sea between the sheet rects: the nil tail, which hides the quad.
    let miss: Answer = (None, None, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    assert_eq!(hover(&mut s, 0.5, 0.5), miss);

    // A wide continent gives its height the share (`0x4a83c6`); one with no row keeps 64 by 64
    // tiles and a zero quad (`0x4a82a2`, `0x4a8401`).
    s.set_world_map_catalog(vec![
        WorldMapContinentView {
            name: "Wide".into(),
            map_file: "Wide".into(),
            world_rect: (0.0, 0.0, 0.5, 1.0),
            loc_rect: (1.0, 0.0, 1.0, 0.0),
            sheet: Some(WorldMapSheetRow {
                tiles: (0, 9, 0, 4),
                offset: (0.0, 0.0),
                scale: 1.0,
            }),
            ..Default::default()
        },
        WorldMapContinentView {
            name: "Rowless".into(),
            map_file: "Rowless".into(),
            world_rect: (0.5, 0.0, 1.0, 1.0),
            loc_rect: (1.0, 0.0, 1.0, 0.0),
            ..Default::default()
        },
    ]);
    close(
        hover(&mut s, 0.25, 0.5),
        (
            "Wide",
            "Wide",
            [
                1.0,
                0.5,
                10.0 / 62.625,
                5.0 / 41.75,
                -0.6875 / 62.625,
                -11.125 / 41.75,
            ],
        ),
    );
    close(
        hover(&mut s, 0.75, 0.5),
        ("Rowless", "Rowless", [1.0, 1.0, 0.0, 0.0, 0.0, 0.0]),
    );
}

/// At zone level `UpdateMapHighlight` answers a name only (`0x4a812e`): a revealed overlay's
/// sub-area under the cursor, else the neighbouring zone or city whose cell the cursor is in
/// through the displayed zone's rect, never that zone itself. The file name is nil and the
/// geometry zeros, so the stock frame hides the quad.
#[test]
fn worldmap_zone_level_hover_names_without_highlight() {
    let mut s = script();
    push_catalog(&mut s);
    s.run("SetMapZoom(2, 1)").unwrap(); // the Elwynn zone map

    type Answer = (Option<String>, Option<String>, f64, f64, f64, f64, f64, f64);
    let hover = |s: &mut UiScript, x: f32, y: f32| {
        s.eval::<Answer>(&format!("return UpdateMapHighlight({x}, {y})"))
            .unwrap()
    };
    let name_only =
        |name: &str| -> Answer { (Some(name.into()), None, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0) };
    let miss: Answer = (None, None, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);

    // Nothing explored: (0.5, 0.5) is cell 8801, the Stormwind City peer, named and nothing else.
    assert_eq!(hover(&mut s, 0.5, 0.5), name_only("Stormwind City"));
    // Cell 9060 = Elwynn itself: the displayed zone never names itself.
    assert_eq!(hover(&mut s, 0.82, 0.82), miss);
    // An empty cell, no overlay: the tail.
    assert_eq!(hover(&mut s, 0.2, 0.2), miss);
    // Inside Goldshire's hit rect, fogged (bit 124 clear): the pre-search walks only revealed
    // overlays, and cell 8929 under it is empty.
    assert_eq!(hover(&mut s, 0.42, 0.7), miss);

    // Reveal Northshire (bit 125 = word 3, bit 29): the overlay pre-search runs before the grid,
    // so its sub-area wins over the city under (0.5, 0.5).
    let mut explored = vec![0u32; 64];
    explored[3] = 1 << 29;
    s.set_world_map_explored(explored.clone());
    assert_eq!(hover(&mut s, 0.5, 0.5), name_only("Northshire Valley"));
    assert_eq!(hover(&mut s, 0.42, 0.7), miss, "Goldshire is still fogged");
    // Reveal Goldshire too (bit 124).
    explored[3] |= 1 << 28;
    s.set_world_map_explored(explored.clone());
    assert_eq!(hover(&mut s, 0.42, 0.7), name_only("Goldshire"));

    // Only the nameless overlay revealed (bit 126 = word 3, bit 30): its rect contains (0.5, 0.5)
    // but its first area resolves to nothing, so the walk passes it and the grid answers.
    let mut explored = vec![0u32; 64];
    explored[3] = 1 << 30;
    s.set_world_map_explored(explored.clone());
    assert_eq!(hover(&mut s, 0.5, 0.5), name_only("Stormwind City"));
    // Nameless first, Northshire second, both revealed: the walk continues to Northshire.
    explored[3] |= 1 << 29;
    s.set_world_map_explored(explored);
    assert_eq!(hover(&mut s, 0.5, 0.5), name_only("Northshire Valley"));

    // Control: at continent level the hovered zone still lights up, with its art folder.
    s.run("SetMapZoom(2)").unwrap();
    let (name, file, tpx, _, tx, ty, _, _) = hover(&mut s, 0.452843, 0.720880);
    assert_eq!(
        (name.as_deref(), file.as_deref(), tpx),
        (Some("Elwynn Forest"), Some("Elwynn"), 1.0)
    );
    assert!(tx > 0.0 && ty > 0.0);
}

/// Every Lua verb that moves the selection fires `WORLD_MAP_UPDATE` before it returns: the setter
/// `0x4a67a0` signals it at its tail (`0x4a6ce4`), and `SignalEvent` (`0x703e50`) runs each
/// listener in place. The handler already reads the new selection.
#[test]
fn worldmap_update_fires_inside_the_verb_that_moves_the_selection() {
    let mut s = script();
    push_catalog(&mut s);
    s.set_world_map_feed(Some((2, 1)), None, None);
    // Drain the catalog push's own queued event first.
    s.tick(0.01);
    s.run(
        r#"
        heard = {}
        f = CreateFrame("Frame", "MapListener")
        f:RegisterEvent("WORLD_MAP_UPDATE")
        f:SetScript("OnEvent", function()
            table.insert(heard, GetCurrentMapContinent() .. "/" .. GetCurrentMapZone())
        end)
    "#,
    )
    .unwrap();
    let heard = |s: &UiScript, call: &str| {
        s.eval::<String>(&format!(
            "heard = {{}} {call} return table.concat(heard, ',')"
        ))
        .unwrap()
    };
    assert_eq!(heard(&s, "SetMapZoom(1)"), "1/0");
    assert_eq!(heard(&s, "SetMapToCurrentZone()"), "2/1");
    // On the Elwynn map, (0.5, 0.5) drills into the Stormwind City peer.
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(heard(&s, "ProcessMapClick(0.5, 0.5)"), "2/2");
    s.tick(0.01);
    assert_eq!(
        s.eval::<i64>("return table.getn(heard)").unwrap(),
        1,
        "nothing is left queued to fire again on the next tick"
    );
}

/// The setter rebuilds the landmark list for the map it stores before its `WORLD_MAP_UPDATE`
/// (`0x4a6819`, then `0x4a6ce4`): a handler reads the new map's landmarks, each source admitted by
/// its icon at the displayed level and dropped at the near-zero UV (`0x4a6868`/`0x4a687a`).
#[test]
fn the_setter_builds_the_landmarks_before_its_event_fires() {
    let mut s = script();
    push_catalog(&mut s);
    // Map 0's positions project to themselves on Eastern Kingdoms and its zones, and nowhere else.
    s.set_world_loc_projector(Box::new(|(c, _, _), map, x, y| {
        (c == 2 && map == 0).then_some((x, y))
    }));
    let source = |name: &str, pos: (f32, f32), icons: [Option<u32>; 3]| WorldMapLandmarkSource {
        name: name.into(),
        description: String::new(),
        map: 0,
        pos,
        icons,
    };
    s.set_world_map_landmark_sources(vec![
        source("Stormwind", (0.25, 0.5), [None, Some(6), Some(15)]),
        source("Goldshire", (0.5, 0.75), [None, None, Some(15)]),
        // On a rect's edge, one axis non-zero: kept.
        source("Edge", (0.0, 0.5), [None, Some(7), Some(7)]),
        source("Corner", (1e-8, -1e-8), [Some(1), Some(1), Some(1)]),
    ]);
    s.tick(0.01);
    s.run(
        r#"
        f = CreateFrame("Frame")
        f:RegisterEvent("WORLD_MAP_UPDATE")
        f:SetScript("OnEvent", function()
            seen = {}
            for i = 1, GetNumMapLandmarks() do
                local name, _, icon = GetMapLandmarkInfo(i)
                table.insert(seen, name .. ":" .. icon)
            end
        end)
    "#,
    )
    .unwrap();
    let seen = |s: &UiScript, call: &str| {
        s.eval::<String>(&format!("seen = nil {call} return table.concat(seen, ',')"))
            .unwrap()
    };
    assert_eq!(seen(&s, "SetMapZoom(2)"), "Stormwind:6,Edge:7");
    assert_eq!(
        seen(&s, "SetMapZoom(2, 1)"),
        "Stormwind:15,Goldshire:15,Edge:7"
    );
    assert_eq!(seen(&s, "SetMapZoom(1)"), "", "off the projection, none");
    assert_eq!(
        seen(&s, "SetMapZoom(0)"),
        "",
        "and none admitted at world level"
    );
}

/// Overlays reveal per the pushed explored bitset: none before a push, the matching subset after,
/// each with its full info tuple.
#[test]
fn worldmap_overlays_reveal_by_explored_bits() {
    let mut s = script();
    push_catalog(&mut s);
    s.run("SetMapZoom(2, 1)").unwrap(); // the Elwynn zone map

    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 0);

    // Bit 125 set (word 3, bit 29): Northshire reveals, Goldshire stays fogged.
    let mut explored = vec![0u32; 64];
    explored[3] = 1 << 29;
    s.set_world_map_explored(explored);
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 1);
    let (tex, w, h, ox, oy) = s
        .eval::<(String, i64, i64, i64, i64)>("return GetMapOverlayInfo(1)")
        .unwrap();
    assert_eq!(tex, "Interface\\WorldMap\\Elwynn\\NORTHSHIREVALLEY");
    assert_eq!((w, h, ox, oy), (200, 176, 490, 200));

    // Both bits: both overlays, catalog order; out-of-range asks read nil.
    let mut explored = vec![0u32; 64];
    explored[3] = (1 << 29) | (1 << 28);
    s.set_world_map_explored(explored);
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 2);
    assert!(s
        .eval::<bool>("return GetMapOverlayInfo(3) == nil")
        .unwrap());

    // At continent level the overlay family reads empty: fog is a zone-map thing.
    s.run("SetMapZoom(2)").unwrap();
    assert_eq!(s.eval::<i64>("return GetNumMapOverlays()").unwrap(), 0);
}

/// `GetWorldLocMapPosition` (`0x4a88f0`) hands the displayed selection, the truncated map id and
/// the f32 position to the host's projection, answers `(0, 0)` without one, and raises on any
/// non-number argument.
#[test]
fn world_loc_map_position_projects_through_the_host() {
    let mut s = script();
    push_catalog(&mut s);
    assert_eq!(
        s.eval::<(f64, f64)>("return GetWorldLocMapPosition(0, 100, 200)")
            .unwrap(),
        (0.0, 0.0),
        "no projection: the zeroed outputs"
    );
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = seen.clone();
    s.set_world_loc_projector(Box::new(move |sel, map, x, y| {
        log.borrow_mut().push((sel, map, x, y));
        (map == 0).then_some((0.25, 0.75))
    }));
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(
        s.eval::<(f64, f64)>("return GetWorldLocMapPosition(0.9, '-8913.2', 554.6)")
            .unwrap(),
        (0.25, 0.75)
    );
    assert_eq!(
        s.eval::<(f64, f64)>("return GetWorldLocMapPosition(-1, 0, 0)")
            .unwrap(),
        (0.0, 0.0)
    );
    let seen = seen.borrow();
    assert_eq!(seen[0], ((2, 1, None), 0, -8913.2f32, 554.6f32));
    assert_eq!(seen[1].1, u32::MAX, "a negative map id matches nothing");
    for call in [
        "GetWorldLocMapPosition(0, 1)",
        "GetWorldLocMapPosition('x', 1, 1)",
        "GetWorldLocMapPosition(0, nil, 1)",
    ] {
        let err = s.run(call).unwrap_err().to_string();
        assert!(
            err.contains("Usage: GetWorldLocMapPosition(continent, x, y)"),
            "{call}: {err}"
        );
    }
}

/// A world-state packet's rebuild leaves its `WORLD_MAP_UPDATE` to the packet's own signal
/// (`0x48fa0d` into `0x4a6cdf`): the list is rebuilt and nothing is queued.
#[test]
fn a_packet_rebuild_replaces_the_landmarks_and_queues_nothing() {
    let mut s = script();
    s.run(
        r#"
        seen = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("WORLD_MAP_UPDATE")
        f:SetScript("OnEvent", function() seen = seen + 1 end)
        "#,
    )
    .unwrap();
    let source = |name: &str| WorldMapLandmarkSource {
        name: name.into(),
        description: String::new(),
        map: 0,
        pos: (0.2, 0.2),
        icons: [Some(6); 3],
    };
    s.rebuild_world_map_landmarks(vec![source("The Inn")]);
    s.tick(0.0);
    assert_eq!(s.eval::<i64>("return seen").unwrap(), 0);
}

/// The explored bytes' watcher (`0x4a6460` → `0x4a67a0`) takes the bits, rebuilds the landmark list
/// they gate and signals `WORLD_MAP_UPDATE` in place (`0x4a6ce4`), once: a handler reads the new
/// overlays and landmarks, and nothing is left queued for the tick.
#[test]
fn the_explored_watcher_rebuilds_then_signals_once() {
    let mut s = script();
    push_catalog(&mut s);
    s.set_world_loc_projector(Box::new(|(c, _, _), map, x, y| {
        (c == 2 && map == 0).then_some((x, y))
    }));
    s.tick(0.01);
    s.run("SetMapZoom(2, 1)").unwrap();
    s.run(
        r#"
        seen = {}
        f = CreateFrame("Frame")
        f:RegisterEvent("WORLD_MAP_UPDATE")
        f:SetScript("OnEvent", function()
            table.insert(seen, GetNumMapOverlays() .. "/" .. GetNumMapLandmarks())
        end)
    "#,
    )
    .unwrap();
    let source = |name: &str| WorldMapLandmarkSource {
        name: name.into(),
        description: String::new(),
        map: 0,
        pos: (0.3, 0.3),
        icons: [Some(6); 3],
    };
    let bits = |word: usize, bit: u32| {
        let mut explored = vec![0u32; 64];
        explored[word] = 1 << bit;
        explored
    };
    let seen = |s: &UiScript| s.eval::<String>("return table.concat(seen, ',')").unwrap();

    // A packet reveals Goldshire (bit 124) beside Northshire (bit 125), and the sources the bits
    // gate change: one signal, over both.
    let mut both = bits(3, 29);
    both[3] |= 1 << 28;
    s.world_map_explored_changed(both, Some(vec![source("Goldshire Inn"), source("Abbey")]));
    assert_eq!(seen(&s), "2/2");
    // Sources the host does not have leave the list as it stands.
    s.world_map_explored_changed(bits(3, 29), None);
    assert_eq!(seen(&s), "2/2,1/2");
    s.tick(0.01);
    assert_eq!(
        seen(&s),
        "2/2,1/2",
        "the signal is not queued to fire again on the tick"
    );
}

/// The catalog and the instance maps go in at the interface load with no signal, as
/// `CGGameUI::InitializeGame` builds the lists (`0x48f5d1` → `0x4a5d00`) and signals nothing: a
/// listener registered first hears nothing on the tick.
#[test]
fn the_catalog_push_signals_nothing() {
    let mut s = script();
    s.run(
        r#"
        seen = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("WORLD_MAP_UPDATE")
        f:SetScript("OnEvent", function() seen = seen + 1 end)
        "#,
    )
    .unwrap();
    push_catalog(&mut s);
    s.set_world_map_direct_areas(Vec::new());
    s.tick(0.01);
    assert_eq!(s.eval::<i64>("return seen").unwrap(), 0);
    assert_eq!(
        s.eval::<i64>("return table.getn({ GetMapContinents() })")
            .unwrap(),
        2,
        "control: the catalog is in"
    );
}

/// The gossip marker's set and clears re-select the shown map (`0x6dac93`, `0x6d9411`,
/// `0x6d9a4c` → `0x4a67a0`): the list is rebuilt, then `WORLD_MAP_UPDATE` signals before the call
/// returns, once, whether or not the list moved. Sources the host holds are read at the setter's
/// next run, not before.
#[test]
fn a_marker_change_rebuilds_then_signals_in_place() {
    let mut s = script();
    s.set_world_loc_projector(Box::new(|_, _, x, y| Some((x, y))));
    s.tick(0.01);
    s.run(
        r#"
        seen = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("WORLD_MAP_UPDATE")
        f:SetScript("OnEvent", function() table.insert(seen, GetNumMapLandmarks()) end)
        "#,
    )
    .unwrap();
    let marker = WorldMapLandmarkSource {
        name: "Stormwind Warrior Trainer".into(),
        description: String::new(),
        map: 0,
        pos: (0.3, 0.3),
        icons: [Some(6); 3],
    };
    let seen = |s: &UiScript| s.eval::<String>("return table.concat(seen, ',')").unwrap();
    s.world_map_landmarks_changed(Some(vec![marker.clone()]));
    assert_eq!(seen(&s), "1", "the handler read the marker");
    s.world_map_landmarks_changed(None);
    assert_eq!(seen(&s), "1,1", "an unmoved list signals too");
    let mut host = Setter {
        reads: MapSetterReads {
            explored: None,
            sources: Some(Vec::new()),
            player: None,
        },
        ..Default::default()
    };
    s.hosted(&mut host, |s| {
        s.tick(0.01);
        assert_eq!(seen(s), "1,1", "nothing queued for the tick");
        assert_eq!(
            s.eval::<i64>("return GetNumMapLandmarks()").unwrap(),
            1,
            "the host's sources wait for the setter's next run"
        );
        s.run("SetMapZoom(0)").unwrap();
    });
    assert_eq!(seen(&s), "1,1,0", "which reads them");
}

/// A host answering the setter's reads ([`MapSetterQuery`]) and the corpse cache
/// ([`CorpseMapPointQuery`]) from its fields.
#[derive(Default)]
struct Setter {
    reads: MapSetterReads,
    corpse: Option<UnitMapPosition>,
}

impl CallHost for Setter {
    fn apply(&mut self, _: &mut UiScript, _: ScriptCall) -> Option<CallTail> {
        None
    }
    fn read_live(&mut self, ask: &mut crate::script::live::LiveAsk<'_>) -> bool {
        ask.answer(|_: &MapSetterQuery| Some(self.reads.clone()))
            || ask.answer(|_: &CorpseMapPointQuery| Some(self.corpse))
    }
}

/// The setter reads the explored bytes and the landmark sources as it builds (`0x4a6bf4`,
/// `0x4a6819`): a selection made with the host lent shows the overlay and the landmark the host
/// holds, and a host that lacks either leaves the VM's copy standing.
#[test]
fn the_setter_reads_the_bytes_and_the_sources_at_its_run() {
    let mut s = script();
    push_catalog(&mut s);
    s.set_world_loc_projector(Box::new(|(c, _, _), map, x, y| {
        (c == 2 && map == 0).then_some((x, y))
    }));
    let mut northshire = vec![0u32; 64];
    northshire[3] = 1 << 29;
    let inn = WorldMapLandmarkSource {
        name: "Lion's Pride Inn".into(),
        description: String::new(),
        map: 0,
        pos: (0.3, 0.3),
        icons: [Some(6); 3],
    };
    let counts = |s: &UiScript| {
        s.eval::<(i64, i64)>("return GetNumMapOverlays(), GetNumMapLandmarks()")
            .unwrap()
    };
    s.run("SetMapZoom(2, 1)").unwrap();
    assert_eq!(counts(&s), (0, 0), "control: no host, nothing held");
    let mut host = Setter {
        reads: MapSetterReads {
            explored: Some(northshire),
            sources: Some(vec![inn]),
            player: None,
        },
        ..Default::default()
    };
    s.hosted(&mut host, |s| {
        assert_eq!(counts(s), (0, 0), "a getter reads what the last build left");
        s.run("SetMapZoom(2, 1)").unwrap();
        assert_eq!(counts(s), (1, 1), "the setter read both at its run");
    });
    let mut lacking = Setter::default();
    s.hosted(&mut lacking, |s| s.run("SetMapZoom(2, 1)").unwrap());
    assert_eq!(counts(&s), (1, 1), "a host lacking both leaves the copies");
}

/// `SetMapToCurrentZone` resolves the active player at the call (`0x4a7e20` → `0x4a6650`), off
/// its map and the zone `0x494780` stored before it signalled the zone events: a handler of those
/// events lands on the new map even when the frame's feed still holds the old one, and a host that
/// lacks the answer leaves the fed copy.
#[test]
fn set_map_to_current_zone_resolves_the_player_at_the_call() {
    let mut s = script();
    push_catalog(&mut s);
    push_direct_areas(&mut s);
    s.set_world_map_explored(vec![u32::MAX; 64]);
    s.set_world_map_landmark_sources(Vec::new());
    // The feed's copy: the player still in Elwynn, as the frame before the worldport left it.
    s.set_world_map_feed(Some((2, 1)), None, None);
    let info = |s: &UiScript| {
        s.eval::<(Option<String>, i64)>("return GetMapInfo(), GetCurrentMapContinent()")
            .unwrap()
    };
    let mut lacking = Setter::default();
    s.hosted(&mut lacking, |s| s.run("SetMapToCurrentZone()").unwrap());
    assert_eq!(
        info(&s),
        (Some("Elwynn".into()), 2),
        "control: the fed copy"
    );

    let mut host = Setter {
        reads: MapSetterReads {
            explored: None,
            sources: None,
            player: Some((None, Some(443))),
        },
        ..Default::default()
    };
    s.hosted(&mut host, |s| s.run("SetMapToCurrentZone()").unwrap());
    assert_eq!(
        info(&s),
        (Some("WarsongGulch".into()), -1),
        "the player's map now, not the fed copy"
    );
}

/// `GetCorpseMapPosition` reads the corpse cache at the call (`0x4a86df` → `0x4a7960` →
/// `0x492090`) and projects it under its display map onto the displayed map (`0x4a79a4` →
/// `0x4a7360`): (0, 0) with no corpse, off the map, or with no host to ask.
#[test]
fn the_corpse_position_is_read_at_the_call() {
    let mut s = script();
    push_catalog(&mut s);
    project_map_zero(&mut s);
    let corpse = |s: &UiScript| {
        s.eval::<(f64, f64)>("return GetCorpseMapPosition()")
            .unwrap()
    };
    assert_eq!(corpse(&s), (0.0, 0.0), "no host to ask");
    let mut host = Setter {
        corpse: Some(on_ours(0.25, 0.75)),
        ..Default::default()
    };
    s.hosted(&mut host, |s| {
        let (x, y) = corpse(s);
        assert!(
            (x - 0.25).abs() < 1e-6 && (y - 0.75).abs() < 1e-6,
            "{x},{y}"
        );
    });
    host.corpse = Some(UnitMapPosition {
        map: 1,
        x: 0.25,
        y: 0.75,
    });
    s.hosted(&mut host, |s| {
        assert_eq!(corpse(s), (0.0, 0.0), "another map is off this one");
    });
    host.corpse = None;
    s.hosted(&mut host, |s| {
        assert_eq!(corpse(s), (0.0, 0.0), "no corpse")
    });
}
