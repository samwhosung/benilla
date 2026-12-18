//! The world-map data feed behind the stock `WorldMapFrame.xml` and benilla-ui's map verbs:
//!
//! - [`seed_world_map_catalog`], at world entry: the static catalog from `WorldMapArea`,
//!   `AreaTable`, `WorldMapContinent`, `Map` and the `.zmp` bitmaps, built as the reference's
//!   `0x4a5d00` builds it, with the instance maps no continent owns beside it.
//! - [`feed_world_map`], every frame: the player's selection (`0x4a6650`), and its own position
//!   projected onto the displayed map, which the arrows draw.
//! - [`MapPositionLive`]: the unit `GetPlayerMapPosition` projects (`0x4a7870`) and the corpse
//!   `GetCorpseMapPosition` does (`0x4a7960`), read at the call.
//! - [`LandmarkReads`]: the explored bytes and the landmark sources the setter `0x4a67a0` builds
//!   over, read at its run; [`LandmarkLane`] the re-selects the gossip marker makes, each where
//!   it runs.
//! - [`dev_map_jump`]: Alt+click the map to go there.

use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;
use benilla_formats::{
    load_world_map_area_catalog, load_world_map_continent_catalog, load_world_map_overlay_catalog,
    load_zone_map, WorldMapArea,
};
use benilla_ui::script::origin::{within, Origin};
use benilla_ui::script::{
    UiScript, WorldMapContinentView, WorldMapLandmarkSource, WorldMapLevel, WorldMapOverlayView,
    WorldMapSheetRow, WorldMapZoneView,
};

use crate::net::{ObjectStore, SelfPlayer};
use crate::player::Player;
use benilla_assets::MapCatalogRes;
use benilla_assets::{LockRecover, WorldAssets};
use benilla_world::map_proj::{self, WorldProj, ZoneRect};
use benilla_world::world_map::CurrentMap;

/// The app's copy of the pushed catalog's projection data (rects, world-sheet constants), in the
/// engine's order: the indices must agree.
#[derive(Resource, Clone)]
pub(crate) struct WorldMapUiData {
    continents: Vec<ContinentEntry>,
    /// The instance maps no continent owns, `0x4a5d00`'s third array in `WorldMapArea.dbc` file
    /// order, unsorted: what the `-2` direct-area selection resolves against.
    direct: Vec<DirectAreaEntry>,
}

#[derive(Clone)]
pub(crate) struct ContinentEntry {
    map_id: u32,
    proj: Option<WorldProj>,
    rect: ZoneRect,
    zones: Vec<ZoneEntry>,
}

#[derive(Clone)]
struct ZoneEntry {
    area_id: u32,
    rect: ZoneRect,
}

/// One instance map, selected directly rather than through a continent and zone; 1.12 ships
/// three, the battlegrounds.
#[derive(Clone)]
struct DirectAreaEntry {
    /// The `WorldMapArea` row id, which the third selection cell `[0x845074]` holds (`0x4a6717`);
    /// never a list index.
    id: u32,
    /// Matched against the player's map by the resolver (`0x4a66f6`); the projection admits only a
    /// body on this map (`0x4a7437`).
    map_id: u32,
    /// The row's loc rect, which `0x4a7360`'s direct-area leg projects through as a zone's.
    rect: ZoneRect,
    /// What the engine is handed for this row (`GetMapInfo`'s art folder, the overlays).
    view: WorldMapZoneView,
}

fn zone_rect(a: &WorldMapArea) -> ZoneRect {
    ZoneRect {
        left: a.loc_left,
        right: a.loc_right,
        top: a.loc_top,
        bottom: a.loc_bottom,
    }
}

/// One `WorldMapArea` row as the engine sees it. Zones, cities and instance maps are alike: one
/// `0x4a6cf0` lookup answers `GetMapInfo` for all three.
fn map_row_view(
    wma_id: u32,
    a: &WorldMapArea,
    name: String,
    areas: &benilla_formats::AreaTableCatalog,
    wmo: &benilla_formats::WorldMapOverlayCatalog,
) -> WorldMapZoneView {
    WorldMapZoneView {
        name,
        area_id: a.area_id,
        map_file: a.name.clone(),
        loc_rect: (a.loc_left, a.loc_right, a.loc_top, a.loc_bottom),
        // WorldMapOverlay rows by WMA id, each revealed by its covered areas' `exploreFlag` bits.
        overlays: wmo
            .for_area(wma_id)
            .iter()
            .map(|o| WorldMapOverlayView {
                texture: format!("Interface\\WorldMap\\{}\\{}", a.name, o.texture_name),
                width: o.texture_width,
                height: o.texture_height,
                offset_x: o.offset_x,
                offset_y: o.offset_y,
                explore_bits: o
                    .area_id
                    .iter()
                    .filter(|&&aid| aid != 0)
                    .filter_map(|&aid| areas.get(aid).map(|r| r.explore_flag))
                    .collect(),
                hit_rect: (
                    o.hit_rect_top,
                    o.hit_rect_left,
                    o.hit_rect_bottom,
                    o.hit_rect_right,
                ),
                // The hover label is the first area slot's name (`0x4a7fa0` reads `+0x8` only);
                // with no row the overlay is hidden from the hover, not from the draw.
                area_name: areas.name(o.area_id[0]).map(str::to_string),
            })
            .collect(),
    }
}

/// The catalog off the patch chain, the pure half of [`seed_world_map_catalog`]; `None` when a
/// DBC fails to load, which disables the map window.
pub(crate) fn build_catalog(
    chain: &mut benilla_formats::Chain,
    areas: &benilla_formats::AreaTableCatalog,
    maps: &MapCatalogRes,
) -> Option<(Vec<WorldMapContinentView>, WorldMapUiData)> {
    let loaded = load_world_map_area_catalog(&mut *chain).and_then(|wma| {
        let wmc = load_world_map_continent_catalog(&mut *chain)?;
        let wmo = load_world_map_overlay_catalog(&mut *chain)?;
        Ok((wma, wmc, wmo))
    });
    let (wma, wmc, wmo) = match loaded {
        Ok(t) => t,
        Err(e) => {
            error!("world map: DBC load failed, map window disabled: {e:#}");
            return None;
        }
    };

    // Continents: the areaId 0 rows in WorldMapArea file order, the Lua continent index
    // (`0x4a5d00`'s walk).
    let cont_rows: Vec<(u32, &WorldMapArea)> = wma.iter().filter(|(_, a)| a.area_id == 0).collect();

    let mut entries = Vec::with_capacity(cont_rows.len());
    let mut views = Vec::with_capacity(cont_rows.len());
    for (_, cont) in cont_rows {
        // Zones: this continent's other rows, sorted case-insensitively by AreaTable name, the
        // Lua zone index (`0x4a6390`'s `SStrCmpI`).
        let mut zones: Vec<(u32, &WorldMapArea, String)> = wma
            .iter()
            .filter(|(_, a)| a.map_id == cont.map_id && a.area_id != 0)
            .map(|(id, a)| {
                let name = areas.name(a.area_id).unwrap_or(a.name.as_str()).to_string();
                (id, a, name)
            })
            .collect();
        zones.sort_by_key(|(_, _, name)| name.to_lowercase());

        let proj = wmc.get(cont.map_id).map(|c| WorldProj {
            offset_u: c.offset_x,
            offset_v: c.offset_y,
            scale: c.scale,
        });
        // The world-sheet rect, `0x4a5d00` over the WorldMapContinent tile bounds: the world-level
        // click box, disjoint per continent unlike the art rects.
        let world_rect = wmc
            .get(cont.map_id)
            .zip(proj)
            .map(|(c, p)| {
                map_proj::continent_sheet_rect(
                    (
                        c.left_boundary,
                        c.right_boundary,
                        c.top_boundary,
                        c.bottom_boundary,
                    ),
                    p,
                )
            })
            .unwrap_or((0.0, 0.0, 0.0, 0.0));
        let rect = zone_rect(cont);

        // The area bitmap as 1-based zone indices: the load-time remap `0x4a6070`, a one-hop
        // parent rollup, then the (mapId, areaId) match.
        let zone_grid: Vec<u16> = match load_zone_map(&mut *chain, &cont.name) {
            Ok(grid) => grid
                .iter()
                .map(|&raw| {
                    let mut area_id = raw;
                    if let Some(row) = areas.get(area_id) {
                        if row.zone_id != 0 {
                            area_id = row.zone_id; // one hop, not a full walk
                        }
                    }
                    zones
                        .iter()
                        .position(|(_, a, _)| a.area_id == area_id)
                        .map(|i| i as u16 + 1)
                        .unwrap_or(0)
                })
                .collect(),
            Err(e) => {
                // The client tolerates a missing bitmap: hover and click are inert.
                warn!("world map: no zone bitmap for {}: {e:#}", cont.name);
                Vec::new()
            }
        };

        views.push(WorldMapContinentView {
            // Map.dbc's localized name, never the art folder (`0x4a65a0`).
            name: maps
                .0
                .name(cont.map_id)
                .unwrap_or(cont.name.as_str())
                .to_string(),
            map_file: cont.name.clone(),
            world_rect,
            loc_rect: (cont.loc_left, cont.loc_right, cont.loc_top, cont.loc_bottom),
            sheet: wmc.get(cont.map_id).map(|c| WorldMapSheetRow {
                tiles: (
                    c.left_boundary,
                    c.right_boundary,
                    c.top_boundary,
                    c.bottom_boundary,
                ),
                offset: (c.offset_x, c.offset_y),
                scale: c.scale,
            }),
            zone_grid,
            zones: zones
                .iter()
                .map(|(wma_id, a, name)| map_row_view(*wma_id, a, name.clone(), areas, &wmo))
                .collect(),
        });
        entries.push(ContinentEntry {
            map_id: cont.map_id,
            proj,
            rect,
            zones: zones
                .iter()
                .map(|(_, a, _)| ZoneEntry {
                    area_id: a.area_id,
                    rect: zone_rect(a),
                })
                .collect(),
        });
    }

    // The instance maps: rows with `areaID != 0` on no continent's map, in file order, unsorted
    // (`0x4a5d00`'s passes `0x4a6130` and `0x4a61c9`); the `areaID` test is the reference's,
    // though inert on the shipped data (`0x4a6170`).
    let continent_maps: Vec<u32> = entries.iter().map(|c| c.map_id).collect();
    let direct: Vec<DirectAreaEntry> = wma
        .iter()
        .filter(|(_, a)| a.area_id != 0 && !continent_maps.contains(&a.map_id))
        .map(|(id, a)| DirectAreaEntry {
            id,
            map_id: a.map_id,
            rect: zone_rect(a),
            view: map_row_view(
                id,
                a,
                areas.name(a.area_id).unwrap_or(a.name.as_str()).to_string(),
                areas,
                &wmo,
            ),
        })
        .collect();

    Some((
        views,
        WorldMapUiData {
            continents: entries,
            direct,
        },
    ))
}

#[cfg(test)]
impl WorldMapUiData {
    /// One continent on `map_id`, its own rect `rect`, with one zone of `area_id` over the same
    /// rect, and no instance maps.
    pub(crate) fn one_zone_for_test(map_id: u32, area_id: u32, rect: ZoneRect) -> Self {
        Self {
            continents: vec![ContinentEntry {
                map_id,
                proj: None,
                rect,
                zones: vec![ZoneEntry { area_id, rect }],
            }],
            direct: Vec::new(),
        }
    }
}

/// The built continent catalog, kept for the process: the walk cannot change, so a later login
/// re-seeds its VM from here. The instance maps ride [`WorldMapUiData`].
#[derive(Resource)]
pub(crate) struct WorldMapCatalog(pub(crate) Vec<WorldMapContinentView>);

/// Push the map catalog into the VM before any interface file runs, from
/// [`crate::ui_script::load_ingame_ui_on_world_entry`]: addons read `GetMapContinents` and
/// `GetMapZones` at file scope (Astrolabe builds its zone table there), and the reference holds
/// this DBC data from load.
pub(crate) fn seed_world_map_catalog(world: &mut World, script: &mut UiScript) {
    if !world.contains_resource::<WorldMapCatalog>() {
        let Some((views, data)) = build_catalog_from_world(world) else {
            return;
        };
        info!(
            "world map: catalog — {} continents, {} zones, {} instance maps",
            views.len(),
            views.iter().map(|c| c.zones.len()).sum::<usize>(),
            data.direct.len()
        );
        world.insert_resource(data);
        world.insert_resource(WorldMapCatalog(views));
    }
    let Some(catalog) = world.get_resource::<WorldMapCatalog>() else {
        return;
    };
    script.set_world_map_catalog(catalog.0.clone());
    // The instance maps, at the same edge: the reference fills both containers in one walk.
    if let Some(data) = world.get_resource::<WorldMapUiData>() {
        script.set_world_map_direct_areas(
            data.direct
                .iter()
                .map(|d| (d.id, d.view.clone()))
                .collect::<Vec<_>>(),
        );
    }
}

/// [`build_catalog`] over the app's `Startup` resources; only a bare test world gets `None`.
fn build_catalog_from_world(world: &World) -> Option<(Vec<WorldMapContinentView>, WorldMapUiData)> {
    let assets = world.get_resource::<WorldAssets>()?;
    let maps = world.get_resource::<MapCatalogRes>()?;
    let areas = world.get_resource::<crate::area::AreaTableRes>()?;
    let mut chain = assets.chain.lock_recover();
    build_catalog(&mut chain, &areas.0, maps)
}

/// What the landmark sources are built over besides the rows, the world states and the marker:
/// the map shown and the explored bytes the exploration gate tests (`0x4a6890`-`0x4a68f3`).
struct LandmarkKey {
    map: u32,
    explored: Vec<u32>,
}

/// [`WorldMapLandmarkSource::icons`]' order.
const LEVELS: [WorldMapLevel; 3] = [
    WorldMapLevel::World,
    WorldMapLevel::Continent,
    WorldMapLevel::Zone,
];

/// `0x4a67a0`'s AreaPOI gates, in the reference's order:
///
/// 1. Level flag (`0x4a79b0`): `0x04` at zone level, `0x08` at continent, and both `0x10` and
///    `0x08` at world level, since the chain falls through rather than switching.
/// 2. Exploration (`0x4a6890`-`0x4a68f3`): a signed `AreaID > 0` (`-1` is continent-wide) whose
///    `AreaTable` row has `ExplorationLevel >= 0` must be discovered.
/// 3. World state (`0x4a6903`): a row with a `WorldStateID` shows only while that state is
///    non-zero; the Eastern Plaguelands towers are one row per tower, owner and state.
///
/// The loop reads no `ContinentID`, `Importance`, `FactionID` or `Icon`.
fn landmark_gates_pass(
    poi: &benilla_formats::AreaPoi,
    level: WorldMapLevel,
    areas: &benilla_formats::AreaTableCatalog,
    explored: &[u32],
    world_states: &crate::world_state::WorldStates,
) -> bool {
    let level_ok = match level {
        WorldMapLevel::Zone => poi.flags & 0x04 != 0,
        WorldMapLevel::Continent => poi.flags & 0x08 != 0,
        WorldMapLevel::World => poi.flags & 0x10 != 0 && poi.flags & 0x08 != 0,
    };
    if !level_ok {
        return false;
    }
    // A row the table does not carry passes: the bounds check on `[0xc0e048]`/`[0xc0e04c]`
    // guards the read, not the landmark.
    if poi.area_id as i32 > 0 {
        if let Some(area) = areas.get(poi.area_id) {
            if area.exploration_level >= 0 && !explored_bit(explored, area.explore_flag) {
                return false;
            }
        }
    }
    poi.world_state_id == 0 || world_states.get(poi.world_state_id) != 0
}

/// `PLAYER_EXPLORED_ZONES` bit `bit`, which `0x4a9a40` reads bytewise; the little-endian dword
/// slots hold the same bits.
fn explored_bit(explored: &[u32], bit: u32) -> bool {
    let (slot, within) = (bit as usize / 32, bit % 32);
    explored.get(slot).is_some_and(|w| w & (1 << within) != 0)
}

/// `GetMapLandmarkInfo`'s `textureIndex` (`0x4a8848`-`0x4a8877`): the row's `Icon`, but cell 15
/// at zone level for a row without `Flags & 0x80`, which the shipped data sets on exactly the
/// world-state rows.
fn landmark_texture_index(poi: &benilla_formats::AreaPoi, level: WorldMapLevel) -> u32 {
    /// The generic zone-level POI cell of `Interface\Minimap\POIIcons`.
    const ZONE_SUBSTITUTE: u32 = 15;
    match poi.flags & 0x80 != 0 || level != WorldMapLevel::Zone {
        true => poi.icon,
        false => ZONE_SUBSTITUTE,
    }
}

/// Which map the player's position selects (`0x4a6650`), in the Lua-visible encoding; at most one
/// leg is set, since the instance-map loop runs only on a continent miss (`0x4a66c3`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct PlayerSelection {
    /// The 1-based `(continent, zone)`, zone 0 for the continent map: `SetMap(continent, -1)`,
    /// which `GetCurrentMapZone` (`0x4a7f00`) reads back as 0.
    zone: Option<(u32, u32)>,
    /// The `WorldMapArea` row id of the instance map the player is on.
    direct: Option<u32>,
}

/// `SetMapToCurrentZone`'s resolver `0x4a6650` (`0x4a7e20`), which the engine's world-enter sync
/// `0x4947ac` also calls: the continent carrying the player's map, then its zone, where a zone
/// miss leaves the continent map; only on a continent miss, the first instance map on the
/// player's map (`SetMap(-2, id)`, `0x4a6717`); else the world view.
fn resolve_player_selection(
    data: &WorldMapUiData,
    map_id: u32,
    top_zone: Option<u32>,
) -> PlayerSelection {
    if let Some(ci) = data.continents.iter().position(|c| c.map_id == map_id) {
        let zone = top_zone
            .and_then(|top| {
                data.continents[ci]
                    .zones
                    .iter()
                    .position(|z| z.area_id == top)
            })
            .map_or(0, |zi| zi as u32 + 1);
        return PlayerSelection {
            zone: Some((ci as u32 + 1, zone)),
            direct: None,
        };
    }
    PlayerSelection {
        zone: None,
        direct: data
            .direct
            .iter()
            .find(|d| d.map_id == map_id)
            .map(|d| d.id),
    }
}

/// The engine's world-enter sync, `0x494780`'s `old == 0` leg into `0x4a6650`, which fires once
/// per session: it waits for a known zone (`0x67e510` bails on 0), then applies whatever the
/// resolver answers, its failure legs' world view (`0x4a667e`/`0x4a670b`) and an instance map
/// included.
fn world_enter_selection(
    synced: bool,
    top_zone: Option<u32>,
    player: PlayerSelection,
) -> Option<PlayerSelection> {
    (!synced && top_zone.is_some()).then_some(player)
}

/// A position's UV on the displayed map (`0x4a7360`), `None` off it, which Lua sees as the
/// `(0, 0)` hide: the world sheet projects through the position's own continent constants, a
/// continent or zone through its rect, an instance map through its row's rect (`0x4a73e0`). The
/// last two require the position's own map (`0x4a7437`; `0x4a7870` passes the unit's).
pub(crate) fn project_on_displayed(
    data: &WorldMapUiData,
    selection: (u32, u32, Option<u32>),
    pos_map: u32,
    px: f32,
    py: f32,
) -> Option<(f32, f32)> {
    match selection {
        // The direct cell first: it shares the `(0, 0)` pair with the world sheet.
        (_, _, Some(id)) => data
            .direct
            .iter()
            .find(|d| d.id == id && d.map_id == pos_map)
            .map(|d| map_proj::zone_uv(d.rect, px, py)),
        (0, _, None) => data
            .continents
            .iter()
            .find(|cont| cont.map_id == pos_map)
            .and_then(|cont| cont.proj)
            .map(|p| map_proj::world_uv(p, px, py)),
        (c, z, None) => data
            .continents
            .get(c as usize - 1)
            .filter(|cont| cont.map_id == pos_map)
            .and_then(|cont| match z {
                0 => Some(cont.rect),
                z => cont.zones.get(z as usize - 1).map(|zone| zone.rect),
            })
            .map(|rect| map_proj::zone_uv(rect, px, py)),
    }
}

/// Hand the engine `GetWorldLocMapPosition`'s projection (`0x4a7360`) over a copy of the catalog.
fn install_world_loc_projector(script: &mut UiScript, data: &WorldMapUiData) {
    let copy = data.clone();
    // Its first landmark list queues `WORLD_MAP_UPDATE`: the projector's install.
    within(
        Origin::Allowed("ui_world_map::install_world_loc_projector"),
        || {
            script.set_world_loc_projector(Box::new(move |selection, map, x, y| {
                project_on_displayed(&copy, selection, map, x, y)
            }))
        },
    );
}

/// [`feed_world_map`]'s memos under one [`crate::ui_script::VmMemo`], so a new VM resets them all.
#[derive(Default)]
struct FeedMemos {
    /// The world-enter sync has run: the reference's `old == 0` gate.
    map_synced: bool,
    /// `GetWorldLocMapPosition`'s projection is installed over the current catalog.
    projector: bool,
}

/// `GetPlayerMapPosition`'s read of a unit at the call, the host's half of
/// [`benilla_ui::script::UnitMapPositionQuery`] (`0x4a7870`): the objects and the group's records
/// as of the drain's place, each position where it stands now; and `GetCorpseMapPosition`'s of the
/// corpse cache ([`benilla_ui::script::CorpseMapPointQuery`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct MapPositionLive<'w, 's> {
    index: Option<Res<'w, crate::net::GuidIndex>>,
    stores: crate::ui_unit::views::ViewStores<'w, 's>,
    me: Query<'w, 's, Entity, With<SelfPlayer>>,
    /// Our own position, which the arrow's projection reads too.
    player: Option<Res<'w, Player>>,
    /// Each unit's position as of here, composed through its parents on demand.
    transforms: bevy::transform::helper::TransformHelper<'w, 's>,
    map: Option<Res<'w, CurrentMap>>,
    group: Option<Res<'w, crate::ui_party::GroupState>>,
    areas: Option<Res<'w, crate::area::AreaTableRes>>,
    /// The corpse cache the corpse query's answer fills (`0x492010`).
    death: Option<Res<'w, crate::death::DeathNet>>,
}

impl MapPositionLive<'_, '_> {
    /// `0x4a7870` on `guid`: a player object the manager holds (`0x4a78ae`, typemask 0x10) at its
    /// position (`0x4a78c1`) under our map (`0x4a78e2` → `0x5ea700`); else its group record
    /// (`0x4a78fd` → `0x496400`), unless the status has bit 0x20 (`0x4a7906`), at the record's
    /// position words (`0x4a7929`, `0x4a792d`) under the map of its zone's `AreaTable` row
    /// (`0x4a790c`-`0x4a7934`); a zone with no row is neither (`0x4a7927`).
    fn position(&self, guid: u64) -> Option<benilla_ui::script::UnitMapPosition> {
        use benilla_protocol::messages::ObjectType;
        let entity = self.index.as_deref().and_then(|i| i.0.get(&guid).copied());
        let held = self
            .stores
            .at(guid, entity)
            .is_some_and(|s| s.0.object_type() == Some(ObjectType::Player));
        if held {
            let entity = entity?;
            let at = if self.me.single().ok() == Some(entity) {
                self.player.as_deref()?.pos
            } else {
                self.transforms
                    .compute_global_transform(entity)
                    .ok()?
                    .translation()
            };
            let wow = bevy_to_wow(at);
            return Some(benilla_ui::script::UnitMapPosition {
                map: self.map.as_deref()?.0,
                x: wow[0],
                y: wow[1],
            });
        }
        let group = self.group.as_deref()?;
        let record = self.stores.records(&group.stats).get(&guid)?;
        if record.status.unwrap_or(0) & 0x20 != 0 {
            return None;
        }
        let row = self.areas.as_deref()?.0.get(u32::from(record.zone?))?;
        let (x, y) = record.position?;
        Some(benilla_ui::script::UnitMapPosition {
            map: row.map_id,
            x: f32::from(x),
            y: f32::from(y),
        })
    }

    /// `0x492090`'s copy of the cache: the display map `0xb4e31c` and the position, `None` with
    /// no corpse cached.
    fn corpse(&self) -> Option<benilla_ui::script::UnitMapPosition> {
        let corpse = self.death.as_deref()?.corpse.as_ref()?;
        Some(benilla_ui::script::UnitMapPosition {
            // A negative map, the reset cache's -1, names no row, so it projects nowhere.
            map: u32::try_from(corpse.display_map).unwrap_or(u32::MAX),
            x: corpse.position[0],
            y: corpse.position[1],
        })
    }
}

impl crate::script_calls::live::LiveFamily for MapPositionLive<'_, '_> {
    fn answer(&mut self, ask: &mut benilla_ui::script::live::LiveAsk<'_>) -> bool {
        ask.answer(|q: &benilla_ui::script::UnitMapPositionQuery| Some(self.position(q.0)))
            || ask.answer(|_: &benilla_ui::script::CorpseMapPointQuery| Some(self.corpse()))
    }
}

/// What the landmark sources are a function of, as a system reads them.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct LandmarkReads<'w, 's> {
    map: Option<Res<'w, CurrentMap>>,
    self_q: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    areas: Option<Res<'w, crate::area::AreaTableRes>>,
    poi_marker: Option<Res<'w, crate::poi_marker::PoiMarker>>,
    pois: Option<Res<'w, crate::area_poi::AreaPoiRes>>,
    world_states: Option<Res<'w, crate::world_state::WorldStates>>,
    /// The catalog and the stored zone the resolver reads at `SetMapToCurrentZone`'s call.
    data: Option<Res<'w, WorldMapUiData>>,
    committed: Option<Res<'w, crate::area::CommittedZone>>,
}

/// The 64 dwords of `PLAYER_EXPLORED_ZONES` as the store holds them.
pub(crate) fn explored_of(fields: &benilla_protocol::ObjectFields) -> Vec<u32> {
    (0..benilla_protocol::messages::PLAYER_EXPLORED_ZONES_SLOTS)
        .map(|i| fields.player_explored_zone_slot(i))
        .collect()
}

impl LandmarkReads<'_, '_> {
    /// The active player's explored bytes as they stand, `None` with no active player held.
    fn explored(&self) -> Option<Vec<u32>> {
        self.self_q.iter().next().map(|store| explored_of(&store.0))
    }

    /// What the sources are built over now, `None` without the map data.
    fn key(&self) -> Option<LandmarkKey> {
        self.key_over(self.explored().unwrap_or_default())
    }

    /// [`Self::key`] over `explored`, the bytes as a packet's notify pass left them; `None`
    /// without the map, the area table, the marker's record or the world states.
    fn key_over(&self, explored: Vec<u32>) -> Option<LandmarkKey> {
        let (map, _) = (self.map.as_deref()?, self.areas.as_deref()?);
        let _ = (self.poi_marker.as_deref()?, self.world_states.as_deref()?);
        Some(LandmarkKey {
            map: map.0,
            explored,
        })
    }

    /// The DBC rows first, in file order, the Lua landmark index (`0x4a6819`'s walk of
    /// `[0xc0e054]`), then the guard-directions marker, last (`0x4a69c7`): no gate and no icon
    /// substitution, only the near-zero skip.
    fn sources(&self, key: &LandmarkKey) -> Vec<WorldMapLandmarkSource> {
        let (Some(areas), Some(world_states), Some(marker)) = (
            self.areas.as_deref(),
            self.world_states.as_deref(),
            self.poi_marker.as_deref(),
        ) else {
            return Vec::new();
        };
        let mut sources: Vec<WorldMapLandmarkSource> = self
            .pois
            .as_ref()
            .map(|pois| {
                pois.0
                    .rows()
                    .filter_map(|(_, poi)| {
                        let icons = LEVELS.map(|level| {
                            landmark_gates_pass(poi, level, &areas.0, &key.explored, world_states)
                                .then(|| landmark_texture_index(poi, level))
                        });
                        icons
                            .iter()
                            .any(Option::is_some)
                            .then(|| WorldMapLandmarkSource {
                                name: poi.name.clone(),
                                description: poi.description.clone(),
                                map: poi.continent_id,
                                pos: (poi.pos[0], poi.pos[1]),
                                icons,
                            })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(poi) = marker.on_map(key.map) {
            sources.push(WorldMapLandmarkSource {
                name: poi.name.clone(),
                description: poi.description.clone(),
                map: poi.continent_id,
                pos: (poi.pos[0], poi.pos[1]),
                icons: [Some(poi.icon); 3],
            });
        }
        sources
    }

    /// The explored bytes' watcher (`0x4a6460` → `0x4a67a0`) over `explored`, the bytes as the
    /// update packet left them: the engine takes them, rebuilds the landmark list they gate and
    /// signals `WORLD_MAP_UPDATE` in place.
    pub(crate) fn explored_zones_changed(&self, script: &mut UiScript, explored: Vec<u32>) {
        let sources = self
            .key_over(explored.clone())
            .map(|key| self.sources(&key));
        script.world_map_explored_changed(explored, sources);
    }

    /// A world-state packet's rebuild, made where its signal fires so the `WORLD_MAP_UPDATE` that
    /// follows reads the new list (`0x4a67a0` builds, then signals).
    pub(crate) fn rebuild_for_packet(&self, script: &mut UiScript) {
        if let Some(key) = self.key() {
            script.rebuild_world_map_landmarks(self.sources(&key));
        }
    }

    /// The resolver's answer for the active player now (`0x4a6650`), off its map and the stored
    /// zone, `None` without the map or the catalog: a handler of the zone events that calls
    /// `SetMapToCurrentZone` lands on the zone just committed, as `0x494780` stores it first.
    fn player_selection(&self) -> Option<benilla_ui::script::PlayerMapSelection> {
        let sel = resolve_player_selection(
            self.data.as_deref()?,
            self.map.as_deref()?.0,
            self.committed.as_deref().and_then(|c| c.0),
        );
        Some((sel.zone, sel.direct))
    }

    /// The sources as the state stands now, `None` without the map and the area table: what the
    /// setter reads where the gossip marker's set or clear runs it ([`LandmarkLane`]).
    pub(crate) fn sources_now(&self) -> Option<Vec<WorldMapLandmarkSource>> {
        self.key().map(|key| self.sources(&key))
    }
}

/// The setter's reads at its run (`0x4a67a0`), the host's half of
/// [`benilla_ui::script::MapSetterQuery`]: a Lua verb's selection, the engine's world-enter sync
/// and the projection's install build over the bytes and the sources as they stand, as the
/// reference's setter reads the active player and the tables while it builds (`0x4a6bf4`,
/// `0x4a6819`).
impl crate::script_calls::live::LiveFamily for LandmarkReads<'_, '_> {
    fn answer(&mut self, ask: &mut benilla_ui::script::live::LiveAsk<'_>) -> bool {
        ask.answer(|_: &benilla_ui::script::MapSetterQuery| {
            Some(benilla_ui::script::MapSetterReads {
                explored: self.explored(),
                sources: self.sources_now(),
                player: self.player_selection(),
            })
        })
    }
}

/// The gossip marker's re-selects of the shown map, each fired at its place among the other
/// lanes' items ([`crate::lanes`]): the set in `SMSG_GOSSIP_POI`'s handler (`0x4e28aa` →
/// `0x6dac10` → `0x6dac93`) and the clears in the minimap's update, at the deadline (`0x6d9411`)
/// and on arrival (`0x6d9a4c`). Each calls the setter `0x4a67a0`, which rebuilds the landmark
/// list and signals `WORLD_MAP_UPDATE` (`0x4a6ce4`). An item carries the sources as its push
/// read them, `None` without the map data.
#[derive(Resource, Default)]
pub(crate) struct LandmarkLane {
    items: std::collections::VecDeque<(crate::lanes::Stamp, Option<Vec<WorldMapLandmarkSource>>)>,
}

impl LandmarkLane {
    /// Queue a re-select over `sources`, stamped now, behind everything stamped before it.
    pub(crate) fn push(&mut self, sources: Option<Vec<WorldMapLandmarkSource>>) {
        let stamp = crate::lanes::stamp();
        let at = self.items.partition_point(|(s, _)| *s < stamp);
        self.items.insert(at, (stamp, sources));
    }

    fn head(&self) -> Option<crate::lanes::Stamp> {
        self.items.front().map(|(s, _)| *s)
    }
}

/// The lane's firing: each item the drain admits, the setter run with the host lent. It stops
/// after an item whose firing stamped anything, so what that pushed fires next.
fn fire_landmarks(
    In(until): In<crate::lanes::Until>,
    mut vm: crate::script_calls::HostedVm,
    mut lane: ResMut<LandmarkLane>,
) {
    if !vm.run(|script| script.is_some()) {
        return;
    }
    while let Some(at) = lane.head().filter(|&s| until.admits(s)) {
        let Some((_, sources)) = lane.items.pop_front() else {
            return;
        };
        let ((), moved) = crate::lanes::firing(at, || {
            vm.run(|script| {
                if let Some(script) = script {
                    script.world_map_landmarks_changed(sources);
                }
            })
        });
        if moved {
            return;
        }
    }
}

/// A signal is for the interface that was up: with none, the lane empties.
fn drop_landmark_signals(mut lane: ResMut<LandmarkLane>) {
    lane.items.clear();
}

/// The frame's feed: the player's zone and position on the displayed map, the facing of the object
/// the camera follows, the projection's install, and the engine's world-enter selection. The
/// explored bytes and the landmark sources the setter builds over are read at its run, and the
/// corpse at `GetCorpseMapPosition`'s call, through the host ([`LandmarkReads`],
/// [`MapPositionLive`]).
fn feed_world_map(
    mut vm: crate::script_calls::VmWith<crate::player::FollowedObject<'static, 'static>>,
    data: Option<Res<WorldMapUiData>>,
    player: Res<Player>,
    map: Option<Res<CurrentMap>>,
    committed: Res<crate::area::CommittedZone>,
    mut memo: Local<crate::ui_script::VmMemo<FeedMemos>>,
) {
    let followed_facing = vm.own().facing();
    vm.run(|script| {
        let (Some(script), Some(data), Some(map)) = (script, data, map) else {
            return;
        };
        let wow = bevy_to_wow(player.pos);
        let (wx, wy) = (wow[0], wow[1]);

        // The resolver matches the rows against the stored zone `0xb4e314` (`0x4a6765`), which
        // only the area poll's commit writes (`0x49479a`), never the live leaf.
        let top_zone = committed.0;
        let player_sel = resolve_player_selection(&data, map.0, top_zone);

        // `GetWorldLocMapPosition` and the setter's landmark pass project synchronously with the
        // engine's own selection, so the engine holds the projection over its own copy of the
        // catalog.
        {
            let memo = memo.get(script);
            if !memo.projector || data.is_changed() {
                memo.projector = true;
                install_world_loc_projector(script, &data);
            }
        }

        // First world enter: the zone updater `0x494780` (`crate::area`), finding the cached zone
        // id 0, selects the player's zone itself through `0x4a6650` and the setter `0x4a67a0`
        // before any Lua asks. Once per VM, each login being a first enter.
        {
            let memo = memo.get(script);
            if let Some(sel) = world_enter_selection(memo.map_synced, top_zone, player_sel) {
                memo.map_synced = true;
                let (c, z) = sel.zone.unwrap_or((0, 0));
                // The first world enter's selection, its signal queued (the module's deviation).
                within(Origin::Allowed("ui_world_map::feed_world_map"), || {
                    script.sync_world_map_to_player_zone(c, z, sel.direct)
                });
            }
        }

        let uv = project_on_displayed(&data, script.world_map_selection(), map.0, wx, wy);
        script.set_world_map_feed(player_sel.zone, uv, followed_facing);
        // The instance-map leg for `SetMapToCurrentZone`, which the battlefield minimap calls on
        // `PLAYER_ENTERING_WORLD` (`Blizzard_BattlefieldMinimap.lua:58-62`).
        script.set_world_map_player_direct_area(player_sel.direct);
    })
}

/// Alt+click the world map to go there, a dev jump: the click's UV back through the displayed
/// rect to a world `(x, y)`, sent as vmangos's `.go xy x y <mapid>` so the server finds the ground.
/// It declines on the world sheet, where the client's click law `0x4a7100` does not invert its
/// projection (`map_proj::world_click_world`). The click is not consumed: the stock
/// `WorldMapButton_OnClick` still zooms into the clicked zone.
fn dev_map_jump(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    data: Option<Res<WorldMapUiData>>,
    net: Res<crate::net::NetCommands>,
    // `widescreen` is a CVar knob, which the call host's callbacks write.
    mut vm: crate::script_calls::VmWith<Option<Res<'static, crate::video::Widescreen>>>,
) {
    let widescreen = vm.own().as_deref().copied();
    vm.run(|script| {
        // A dev affordance compiled into every build, so gated at run time.
        if !crate::run_mode::dev_affordances() {
            return;
        }
        let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
        if !alt || !buttons.just_pressed(MouseButton::Left) {
            return;
        }
        let (Some(script), Some(data), Ok(window)) = (script, data, windows.single()) else {
            return;
        };
        let Some(cursor) = window.cursor_position() else {
            return;
        };
        // Window px (y-down) to the VM's y-up root units, as the pointer feed converts them.
        let screen = crate::ui_script::UiScreen::of_window(window, widescreen.as_ref());
        let at = crate::ui_script::window_to_ui(screen, cursor);
        let Some((u, v)) = script.world_map_uv_at(at.x, at.y) else {
            return;
        };
        let (c, z, direct) = script.world_map_selection();
        // An instance map inverts like a zone, through `0x4a7100`'s zone mode.
        let (rect, map_id) = match direct {
            Some(id) => match data.direct.iter().find(|d| d.id == id) {
                Some(d) => (d.rect, d.map_id),
                None => return,
            },
            None => {
                let Some(cont) = c
                    .checked_sub(1)
                    .and_then(|i| data.continents.get(i as usize))
                else {
                    info!(
                        "map-jump: no exact click→world law at the world level — zoom into a \
                     continent first"
                    );
                    return;
                };
                let rect = match z.checked_sub(1) {
                    None => cont.rect,
                    Some(i) => match cont.zones.get(i as usize) {
                        Some(zone) => zone.rect,
                        None => return,
                    },
                };
                (rect, cont.map_id)
            }
        };
        // `zone_world` lerps both axes by one `t`, the reference's shape, so it runs once per axis.
        let (_, wy) = map_proj::zone_world(rect, u);
        let (wx, _) = map_proj::zone_world(rect, v);
        let text = format!(".go xy {wx:.2} {wy:.2} {map_id}");
        info!("map-jump: {text}");
        let _ = net.0.send(crate::net::ClientCommand::Chat {
            kind: crate::net::ChatKind::Say,
            target: None,
            text,
            language: None,
        });
    })
}

/// The world-map data feed.
pub(crate) struct WorldMapUiPlugin;

impl Plugin for WorldMapUiPlugin {
    fn build(&self, app: &mut App) {
        use crate::lanes::LaneApp;
        app.init_resource::<LandmarkLane>()
            .add_lane(
                "landmarks",
                |world| world.get_resource::<LandmarkLane>()?.head(),
                fire_landmarks,
                None,
            )
            .add_systems(
                Update,
                (
                    // After the script tick: a selection changed this tick projects on the next.
                    feed_world_map
                        .after(crate::ui_script::UiTick)
                        // The commit's zone is read in its own frame (`0x4947ac` runs inside it).
                        .after(crate::area::feed_zone_events),
                    // After the script tick, so the jump hit-tests this tick's frame rects.
                    dev_map_jump.after(crate::ui_script::UiTick),
                    drop_landmark_signals
                        .in_set(crate::ui_script::UiFeed)
                        .run_if(not(crate::ui_script::ingame_ui_up)),
                ),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world_state::WorldStates;
    use benilla_formats::AreaPoi;

    /// A bare row; each test sets only the columns its gate reads.
    fn poi(flags: u32, area_id: u32, world_state_id: u32) -> AreaPoi {
        AreaPoi {
            importance: 0,
            icon: 4,
            faction_id: 0,
            pos: [0.0, 0.0, 0.0],
            continent_id: 0,
            flags,
            area_id,
            name: String::new(),
            description: String::new(),
            world_state_id,
        }
    }

    fn empty_areas() -> benilla_formats::AreaTableCatalog {
        benilla_formats::AreaTableCatalog::from_rows(Vec::new())
    }

    #[test]
    fn the_level_flag_chain_falls_through_at_world_level() {
        let (areas, states, explored) = (empty_areas(), WorldStates::default(), Vec::new());
        let pass = |flags, level| {
            landmark_gates_pass(&poi(flags, 0, 0), level, &areas, &explored, &states)
        };

        // A town (0x0d = 0x01|0x04|0x08): zone and continent, not the world sheet.
        assert!(pass(0x0d, WorldMapLevel::Zone));
        assert!(pass(0x0d, WorldMapLevel::Continent));
        assert!(!pass(0x0d, WorldMapLevel::World));

        // A capital (0x1d = 0x0d|0x10): all three.
        assert!(pass(0x1d, WorldMapLevel::Zone));
        assert!(pass(0x1d, WorldMapLevel::Continent));
        assert!(pass(0x1d, WorldMapLevel::World));

        // An Eastern Plaguelands tower (0x87 = 0x01|0x02|0x04|0x80): zone only.
        assert!(pass(0x87, WorldMapLevel::Zone));
        assert!(!pass(0x87, WorldMapLevel::Continent));
        assert!(!pass(0x87, WorldMapLevel::World));

        // `0x10` alone, which 1.12 does not ship: world level still wants `0x08`.
        assert!(!pass(0x10, WorldMapLevel::World));
        assert!(!pass(0x10, WorldMapLevel::Continent));
        assert!(!pass(0x10, WorldMapLevel::Zone));
    }

    #[test]
    fn a_world_state_row_appears_only_while_its_key_is_set() {
        let (areas, explored) = (empty_areas(), Vec::new());
        let mut states = WorldStates::default();
        // 2372 / 2373 are the real pair for Northpass Tower: Alliance-held / Horde-held.
        let alliance = poi(0x87, 0, 2372);
        let horde = poi(0x87, 0, 2373);
        let plain = poi(0x87, 0, 0);
        let pass = |p: &AreaPoi, st: &WorldStates| {
            landmark_gates_pass(p, WorldMapLevel::Zone, &areas, &explored, st)
        };

        assert!(
            pass(&plain, &states),
            "an ungated row is always a candidate"
        );
        assert!(!pass(&alliance, &states), "nothing received yet");
        assert!(!pass(&horde, &states));

        states.write(&[(2372, 1)]);
        assert!(pass(&alliance, &states));
        assert!(!pass(&horde, &states));

        states.write(&[(2372, 0), (2373, 1)]);
        assert!(!pass(&alliance, &states));
        assert!(pass(&horde, &states));
    }

    #[test]
    fn the_exploration_gate_reads_the_right_bit_and_exempts_the_right_rows() {
        use benilla_formats::AreaTableRow;
        let row = |explore_flag, exploration_level| AreaTableRow {
            map_id: 0,
            zone_id: 0,
            explore_flag,
            flags: 0,
            faction_group_mask: 0,
            exploration_level,
            name: String::new(),
        };
        let areas = benilla_formats::AreaTableCatalog::from_rows(vec![
            (139, row(40, 0)),  // gated
            (200, row(41, -1)), // exempt by ExplorationLevel
        ]);
        let states = WorldStates::default();
        // Bit 40 → slot 1, bit 8 within it.
        let unexplored = vec![0u32; 4];
        let explored = {
            let mut v = vec![0u32; 4];
            v[1] = 1 << 8;
            v
        };
        let pass = |p: &AreaPoi, ex: &[u32]| {
            landmark_gates_pass(p, WorldMapLevel::Zone, &areas, ex, &states)
        };

        assert!(!pass(&poi(0x04, 139, 0), &unexplored), "not discovered yet");
        assert!(pass(&poi(0x04, 139, 0), &explored));
        assert!(
            pass(&poi(0x04, 200, 0), &unexplored),
            "ExplorationLevel -1 exempts the row"
        );
        assert!(
            pass(&poi(0x04, u32::MAX, 0), &unexplored),
            "AreaID -1 (continent-wide) is not > 0, so no gate"
        );
        assert!(pass(&poi(0x04, 0, 0), &unexplored), "AreaID 0 likewise");
        assert!(
            pass(&poi(0x04, 999, 0), &unexplored),
            "an AreaID the table does not carry cannot be tested"
        );
    }

    #[test]
    fn the_zone_level_icon_substitution_spares_the_world_state_rows() {
        let town = poi(0x0d, 0, 0);
        let tower = poi(0x87, 0, 2372);
        assert_eq!(landmark_texture_index(&town, WorldMapLevel::Zone), 15);
        assert_eq!(
            landmark_texture_index(&town, WorldMapLevel::Continent),
            town.icon
        );
        assert_eq!(
            landmark_texture_index(&town, WorldMapLevel::World),
            town.icon
        );
        for level in [
            WorldMapLevel::Zone,
            WorldMapLevel::Continent,
            WorldMapLevel::World,
        ] {
            assert_eq!(
                landmark_texture_index(&tower, level),
                tower.icon,
                "Flags & 0x80 escapes the substitution at every level"
            );
        }
    }

    #[test]
    fn the_selection_pair_maps_onto_the_reference_levels() {
        assert_eq!(WorldMapLevel::of((0, 0, None)), WorldMapLevel::World);
        assert_eq!(
            WorldMapLevel::of((0, 3, None)),
            WorldMapLevel::World,
            "continent 0 wins"
        );
        assert_eq!(WorldMapLevel::of((2, 0, None)), WorldMapLevel::Continent);
        assert_eq!(WorldMapLevel::of((2, 7, None)), WorldMapLevel::Zone);
        assert_eq!(WorldMapLevel::of((0, 0, Some(443))), WorldMapLevel::Zone);
    }

    #[test]
    fn the_real_table_gates_the_epl_towers_and_the_city_icons() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let pois = benilla_formats::load_area_poi_catalog(&mut chain).expect("AreaPOI");
        let areas = benilla_formats::load_area_table_catalog(&mut chain).expect("AreaTable");
        let nothing_explored = vec![0u32; 64];

        // The towers: Northpass Tower's Alliance-held row.
        let (_, tower) = pois
            .rows()
            .find(|(id, _)| *id == 1768)
            .expect("AreaPOI 1768");
        assert_eq!(tower.name, "Northpass Tower");
        assert_eq!(tower.world_state_id, 2372);
        assert_eq!(
            tower.flags & 0x80,
            0x80,
            "escapes the level-15 substitution"
        );
        assert_eq!(tower.area_id, 139, "Eastern Plaguelands");

        let mut states = WorldStates::default();
        let explored_epl = {
            let bit = areas.get(139).expect("EPL area row").explore_flag;
            let mut v = vec![0u32; 64];
            v[bit as usize / 32] |= 1 << (bit % 32);
            v
        };
        let tower_shows = |st: &WorldStates, ex: &[u32]| {
            landmark_gates_pass(tower, WorldMapLevel::Zone, &areas, ex, st)
        };
        assert!(
            !tower_shows(&states, &explored_epl),
            "no world states received — no tower icon (this IS the reported bug)"
        );
        states.write(&[(2372, 1)]);
        assert!(tower_shows(&states, &explored_epl), "Alliance holds it");
        assert!(
            !tower_shows(&states, &nothing_explored),
            "and it still needs the zone discovered"
        );
        assert!(
            !landmark_gates_pass(
                tower,
                WorldMapLevel::Continent,
                &areas,
                &explored_epl,
                &states
            ),
            "a tower is a zone-level row (Flags 0x87 carries no 0x08)"
        );

        // The capitals: continent level and exploration-exempt.
        let states = WorldStates::default();
        for (id, name) in [
            (16u32, "Stormwind"),
            (8, "Ironforge"),
            (18, "The Undercity"),
        ] {
            let (_, city) = pois.rows().find(|(r, _)| *r == id).expect("city row");
            assert_eq!(city.name, name);
            assert_eq!(
                city.area_id,
                u32::MAX,
                "continent-wide, so no exploration gate"
            );
            for level in [
                WorldMapLevel::World,
                WorldMapLevel::Continent,
                WorldMapLevel::Zone,
            ] {
                assert!(
                    landmark_gates_pass(city, level, &areas, &nothing_explored, &states),
                    "{name} shows at every level on a fresh character"
                );
            }
            assert_eq!(
                landmark_texture_index(city, WorldMapLevel::Continent),
                city.icon,
                "the city icon is its own at continent level"
            );
            assert_eq!(
                landmark_texture_index(city, WorldMapLevel::Zone),
                15,
                "and the generic cell inside a zone map"
            );
        }
    }

    #[test]
    fn the_catalog_preserves_dbc_file_order() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let a: Vec<u32> = benilla_formats::load_area_poi_catalog(&mut chain)
            .expect("AreaPOI")
            .rows()
            .map(|(id, _)| id)
            .collect();
        let b: Vec<u32> = benilla_formats::load_area_poi_catalog(&mut chain)
            .expect("AreaPOI")
            .rows()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(
            a, b,
            "two loads agree — the order is the file's, not a hash's"
        );
        assert!(a.len() > 300);
        assert_ne!(
            a,
            {
                let mut sorted = a.clone();
                sorted.sort_unstable();
                sorted
            },
            "and it is genuinely file order, not id order"
        );
    }
}

#[cfg(test)]
mod player_zone_tests {
    use super::*;

    fn rect() -> ZoneRect {
        ZoneRect {
            left: 1.0,
            right: -1.0,
            top: 1.0,
            bottom: -1.0,
        }
    }

    /// Kalimdor (map 1), Azeroth (map 0) with Elwynn at index 9 (Lua zone 10), and Warsong
    /// Gulch's real row (`WorldMapArea` 443, map 489) as the one instance map.
    fn data() -> WorldMapUiData {
        WorldMapUiData {
            continents: vec![
                ContinentEntry {
                    map_id: 1,
                    proj: None,
                    rect: rect(),
                    zones: Vec::new(),
                },
                ContinentEntry {
                    map_id: 0,
                    proj: None,
                    rect: rect(),
                    zones: (0..10)
                        .map(|i| ZoneEntry {
                            // index 9 is Elwynn's areaId 12; the rest are filler ids.
                            area_id: if i == 9 { 12 } else { 900 + i },
                            rect: rect(),
                        })
                        .collect(),
                },
            ],
            direct: vec![DirectAreaEntry {
                id: 443,
                map_id: 489,
                rect: rect(),
                view: WorldMapZoneView {
                    name: "Warsong Gulch".into(),
                    area_id: 3277,
                    map_file: "WarsongGulch".into(),
                    loc_rect: (1.0, -1.0, 1.0, -1.0),
                    overlays: Vec::new(),
                },
            }],
        }
    }

    /// `SetMapToCurrentZone`'s resolver `0x4a6650` matches the stored zone `0xb4e314` (`0x4a6765`),
    /// which only the poll's commit writes (`0x49479a`): the live area under the player is not read.
    #[test]
    fn the_map_follows_the_committed_zone_not_the_live_area() {
        use benilla_ui::script::UiScript;

        let mut app = crate::game_plugins::schedule_tests::headless_client_unrun();
        let world = app.world_mut();
        benilla_world::world_point::init_world_point_resources(world);
        let mut player = crate::player::Player::default();
        player.active = true;
        world.insert_resource(player);
        world.insert_resource(benilla_world::world_map::CurrentMap(0));
        world.insert_resource(data());
        world.insert_resource(crate::area::AreaTableRes(
            benilla_formats::AreaTableCatalog::from_rows(Vec::new()),
        ));
        // Standing in Elwynn (12), the poll yet to commit it.
        world.insert_resource(benilla_world::terrain_stream::CurrentArea(Some(12)));
        let mut script = UiScript::new().expect("a VM");
        // The VM's catalog the selection clamps against: Kalimdor bare, Azeroth with ten zones.
        let zones = |n: usize| vec![benilla_ui::script::WorldMapZoneView::default(); n];
        script.set_world_map_catalog(vec![
            benilla_ui::script::WorldMapContinentView::default(),
            benilla_ui::script::WorldMapContinentView {
                zones: zones(10),
                ..Default::default()
            },
        ]);
        world.insert_non_send_resource(script);
        let selection = |app: &mut App| {
            app.world_mut()
                .run_system_cached(feed_world_map)
                .expect("the feed runs");
            crate::script_calls::with_hosted_vm(app.world_mut(), |s| {
                s.expect("a VM").world_map_selection()
            })
        };

        // Before the first commit nothing is stored: the world-enter sync waits (`0x67e510`).
        assert_eq!(selection(&mut app), (0, 0, None));

        // The commit stores Lua zone 6 (area 905) while the live area is still Elwynn.
        app.world_mut()
            .insert_resource(crate::area::CommittedZone(Some(905)));
        assert_eq!(selection(&mut app), (2, 6, None));
    }

    /// The arrows take the facing of the object the camera follows (`0x4a7c7c`-`0x4a7cd5`), and a
    /// lookup that fails writes nothing (`0x4a7ca2`).
    #[test]
    fn the_arrows_take_the_followed_objects_facing() {
        use benilla_ui::script::UiScript;

        let mut app = crate::game_plugins::schedule_tests::headless_client_unrun();
        let world = app.world_mut();
        benilla_world::world_point::init_world_point_resources(world);
        world.insert_resource(crate::player::Player::default());
        world.insert_resource(benilla_world::world_map::CurrentMap(0));
        world.insert_resource(data());
        world.insert_resource(crate::area::AreaTableRes(
            benilla_formats::AreaTableCatalog::from_rows(Vec::new()),
        ));
        crate::player::camera_on_an_eye(world, 4.0);
        let script = UiScript::new().expect("a VM");
        script
            .run(
                r#"P = CreateFrame("Frame", "P") CreateWorldMapArrowFrame(P)
                arrow = ({P:GetChildren()})[1]"#,
            )
            .expect("the arrow");
        world.insert_non_send_resource(script);
        let turned = |app: &mut App| {
            app.world_mut()
                .run_system_cached(feed_world_map)
                .expect("the feed runs");
            let world = app.world();
            world
                .non_send_resource::<UiScript>()
                .run("UpdateWorldMapArrowFrames()")
                .expect("the update");
            crate::script_calls::eval_in_vm::<f32>(world, "return arrow:GetFacing()")
        };

        assert_eq!(turned(&mut app), 4.0);

        app.world_mut()
            .resource_mut::<crate::net::GuidIndex>()
            .0
            .clear();
        assert_eq!(turned(&mut app), 4.0, "kept");
    }

    #[test]
    fn an_unresolved_zone_falls_back_to_the_continent_not_the_world() {
        let d = data();
        let on_continent = |c, z| PlayerSelection {
            zone: Some((c, z)),
            direct: None,
        };

        // Elwynn is continent 2, zone 10.
        assert_eq!(
            resolve_player_selection(&d, 0, Some(12)),
            on_continent(2, 10)
        );

        // An area the catalog has no row for.
        assert_eq!(
            resolve_player_selection(&d, 0, Some(4242)),
            on_continent(2, 0),
            "SetMap(continent, -1); GetCurrentMapZone reads that back as 0"
        );

        // The area feed has not answered yet.
        assert_eq!(
            resolve_player_selection(&d, 0, None),
            on_continent(2, 0),
            "a zone we do not know YET is still this continent"
        );

        // Map 389, Ragefire Chasm, has no `WorldMapArea` row: the world view, `SetMap(-1, -1)`.
        assert_eq!(
            resolve_player_selection(&d, 389, Some(12)),
            PlayerSelection::default()
        );
    }

    /// The engine's `GetWorldLocMapPosition` answers what the feed's own projection answers, on
    /// the engine's selection.
    #[test]
    fn world_loc_map_position_projects_on_the_displayed_map() {
        let mut script = UiScript::new().unwrap();
        install_world_loc_projector(&mut script, &data());
        script.sync_world_map_to_player_zone(0, 0, Some(443));
        assert_eq!(script.world_map_selection(), (0, 0, Some(443)));
        assert_eq!(
            script
                .eval::<(f64, f64)>("return GetWorldLocMapPosition(489, 0, 0)")
                .unwrap(),
            (0.5, 0.5)
        );
        assert_eq!(
            script
                .eval::<(f64, f64)>("return GetWorldLocMapPosition(0, 0, 0)")
                .unwrap(),
            (0.0, 0.0),
            "a position on another map is off this one"
        );
    }

    #[test]
    fn a_battleground_takes_the_orphan_leg_and_projects_on_its_own_rect() {
        let d = data();

        assert_eq!(
            resolve_player_selection(&d, 489, Some(3277)),
            PlayerSelection {
                zone: None,
                direct: Some(443),
            },
            "the orphan leg selects the WorldMapArea row id"
        );
        assert_eq!(
            resolve_player_selection(&d, 0, Some(12)).direct,
            None,
            "a continent match short-circuits before the orphan loop"
        );

        // The fixture rect is [-1, 1] on both axes, so the origin is its centre.
        let sel = (0, 0, Some(443));
        assert_eq!(
            project_on_displayed(&d, sel, 489, 0.0, 0.0),
            Some((0.5, 0.5)),
            "a body in the battleground lands on the battleground map"
        );
        assert_eq!(
            project_on_displayed(&d, sel, 0, 0.0, 0.0),
            None,
            "`0x4a7437`: a body on another map is refused, which is the (0,0) hide sentinel"
        );
        assert_eq!(
            project_on_displayed(&d, (0, 0, Some(9999)), 489, 0.0, 0.0),
            None,
            "an id no row carries resolves to nothing rather than indexing anything"
        );
        assert_eq!(
            project_on_displayed(&d, (0, 0, None), 489, 0.0, 0.0),
            None,
            "the world sheet has no continent for map 489 at all"
        );
        assert_eq!(WorldMapLevel::of(sel), WorldMapLevel::Zone);
        assert_eq!(WorldMapLevel::of((0, 0, None)), WorldMapLevel::World);
    }

    /// `0x494780` calls `0x4a6650` at `0x4947ac` when the cached zone id `[0xb4e314]` was 0.
    #[test]
    fn the_engine_selects_the_players_zone_on_first_world_enter() {
        let on_continent = |c, z| PlayerSelection {
            zone: Some((c, z)),
            direct: None,
        };
        // No area yet: `0x67e510` bails before `0x494780` on a zero zone id.
        assert_eq!(world_enter_selection(false, None, on_continent(2, 0)), None);

        assert_eq!(
            world_enter_selection(false, Some(12), on_continent(2, 10)),
            Some(on_continent(2, 10))
        );

        // Never again: only the world-session teardown `0x491180` re-zeroes `[0xb4e314]`.
        assert_eq!(
            world_enter_selection(true, Some(40), on_continent(2, 22)),
            None
        );

        // An unresolvable player still syncs, to the world view: every exit of `0x4a6650` writes.
        assert_eq!(
            world_enter_selection(false, Some(12), PlayerSelection::default()),
            Some(PlayerSelection::default())
        );

        // Logging straight into a battleground: the one sync carries the instance map.
        let bg = PlayerSelection {
            zone: None,
            direct: Some(443),
        };
        assert_eq!(world_enter_selection(false, Some(3277), bg), Some(bg));
    }
}

#[cfg(test)]
mod direct_area_tests {
    use super::*;

    /// The real catalog off the player's own chain, or a skip.
    fn real_catalog() -> Option<(Vec<WorldMapContinentView>, WorldMapUiData)> {
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let areas = benilla_formats::load_area_table_catalog(&mut chain).expect("AreaTable");
        let maps = benilla_assets::MapCatalogRes(
            benilla_formats::load_map_catalog(&mut chain).expect("Map"),
        );
        Some(build_catalog(&mut chain, &areas, &maps).expect("the real catalog"))
    }

    #[test]
    fn the_real_dbc_carries_exactly_the_three_battleground_orphans() {
        let Some((views, data)) = real_catalog() else {
            return;
        };

        assert_eq!(
            data.direct
                .iter()
                .map(|d| (d.id, d.map_id, d.view.map_file.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (401, 30, "AlteracValley"),
                (443, 489, "WarsongGulch"),
                (461, 529, "ArathiBasin"),
            ],
            "file order, no sort — the reference's fill pass appends as it walks"
        );

        for d in &data.direct {
            assert!(
                !views
                    .iter()
                    .any(|c| c.zones.iter().any(|z| z.map_file == d.view.map_file)),
                "{} is no continent's child",
                d.view.map_file
            );
        }
        assert!(
            data.continents
                .iter()
                .all(|c| c.map_id == 0 || c.map_id == 1),
            "and the continents are still only Azeroth and Kalimdor"
        );

        // Only Alterac Valley has overlay art, 3 rows on WMA 401.
        let overlays = |folder: &str| {
            data.direct
                .iter()
                .find(|d| d.view.map_file == folder)
                .map(|d| d.view.overlays.len())
        };
        assert_eq!(overlays("AlteracValley"), Some(3));
        assert_eq!(overlays("WarsongGulch"), Some(0));
        assert_eq!(overlays("ArathiBasin"), Some(0));
    }

    /// `GetMapInfo()` must answer `"WarsongGulch"` for `Blizzard_BattlefieldMinimap.lua:83-86` to
    /// draw; the continent reads back -1 (`-2 + 1`) and the zone 0.
    #[test]
    fn a_body_in_warsong_gulch_lands_on_the_warsong_gulch_map() {
        let Some((views, data)) = real_catalog() else {
            return;
        };

        let player = resolve_player_selection(&data, 489, Some(3277));
        assert_eq!(
            player,
            PlayerSelection {
                zone: None,
                direct: Some(443),
            }
        );

        let mut script = UiScript::new().expect("a bare engine");
        script.set_world_map_catalog(views);
        script.set_world_map_direct_areas(
            data.direct
                .iter()
                .map(|d| (d.id, d.view.clone()))
                .collect::<Vec<_>>(),
        );
        // The engine's world-enter sync (`0x4947ac`).
        let (c, z) = player.zone.unwrap_or((0, 0));
        script.sync_world_map_to_player_zone(c, z, player.direct);

        assert_eq!(
            script
                .eval::<(String, i64, i64)>(
                    "return GetMapInfo(), GetCurrentMapContinent(), GetCurrentMapZone()"
                )
                .expect("the getters answer"),
            ("WarsongGulch".into(), -1, 0)
        );

        // The blip: the rect centre is the middle of the map, and a body on Azeroth hides.
        let wsg = data
            .direct
            .iter()
            .find(|d| d.id == 443)
            .expect("the Warsong Gulch row");
        let (wx, wy) = (
            (wsg.rect.top + wsg.rect.bottom) / 2.0,
            (wsg.rect.left + wsg.rect.right) / 2.0,
        );
        let selection = script.world_map_selection();
        assert_eq!(selection, (0, 0, Some(443)));
        let uv = project_on_displayed(&data, selection, 489, wx, wy).expect("inside the rect");
        assert!(
            (uv.0 - 0.5).abs() < 1e-5 && (uv.1 - 0.5).abs() < 1e-5,
            "the rect centre is the middle of the battle map, got {uv:?}"
        );
        assert_eq!(project_on_displayed(&data, selection, 0, wx, wy), None);

        // A world-state push or an exploration update re-selects, keeping the instance map: the
        // reference re-passes `direct != -1 ? direct : zone` at all five in-place refresh sites.
        script.set_world_map_explored(vec![u32::MAX; 64]);
        script.set_world_map_player_direct_area(player.direct);
        script
            .run("SetMapToCurrentZone()")
            .expect("the OnShow verb");
        assert_eq!(
            script
                .eval::<(String, i64)>("return GetMapInfo(), GetCurrentMapContinent()")
                .expect("the getters answer"),
            ("WarsongGulch".into(), -1),
            "the instance selection survives every refresh path"
        );

        // A continent selection clears it: `0x4a67a0`'s other legs store -1 there.
        script.run("SetMapZoom(1)").expect("SetMapZoom");
        assert_eq!(
            script.world_map_selection(),
            (1, 0, None),
            "selecting a continent clears the direct cell"
        );
    }
}
