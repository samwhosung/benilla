//! The world-map bindings `WorldMapFrame.lua` reads, over a catalog and a per-frame feed the app
//! pushes (projection stays in `map_proj`); the engine owns the selection, so `SetMapZoom` reads
//! back in the same click.
//!
//! The Lua selection is the client's indices plus one (`0x4a7ed0`, `0x4a7f00`): continent 0 is the
//! world sheet, zone 0 the whole continent; continents in `WorldMapArea` file order (`0x4a5d00`),
//! zones by case-insensitive name (`0x4a6390`). An instance map is a third state (`0x4a67a0`).
//!
//! A Lua verb that moves the selection is the reference's setter `0x4a67a0` whole: it reads the
//! explored bytes and the landmark sources as they stand, through the lent host
//! ([`MapSetterQuery`]), stores the cells, rebuilds the landmark list for the new map, then fires
//! `WORLD_MAP_UPDATE` before it returns (`0x4a6ce4`), so `WorldMapFrame`'s OnShow repaints the map
//! before its first draw.
//!
//! Deviation: the engine's own push (the world-enter sync) queues `WORLD_MAP_UPDATE` for the next
//! frame's tick and fires only on a change, where the reference fires in place from the handler
//! that moved the data: the app's feeds run after the frame's tick.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi;
use super::Model;

/// One zone of a continent; its 1-based position is the Lua zone index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapZoneView {
    /// `AreaTable.dbc`'s localized name, "Elwynn Forest".
    pub name: String,
    /// The `AreaTable.dbc` id the feed's player-zone resolution joins on.
    pub area_id: u32,
    /// The `Interface\WorldMap\<file>\` art folder, `WorldMapArea`'s internal name ("Elwynn").
    pub map_file: String,
    /// The `WorldMapArea` loc rect `(left, right, top, bottom)`; at zone level, the grid's window.
    pub loc_rect: (f32, f32, f32, f32),
    pub overlays: Vec<WorldMapOverlayView>,
}

/// A POI icon on the displayed map, projected to map UV. The reference's builder (`0x4a67a0`)
/// lists the `AreaPOI.dbc` rows past its level, exploration and world-state gates, then the
/// guard-directions marker (`SMSG_GOSSIP_POI`, `+0x10 == 1`), ungated.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapLandmarkView {
    pub name: String,
    /// The second tooltip line, a live status such as "In Conflict"; empty for the guard marker.
    pub description: String,
    /// The `Interface\Minimap\POIIcons` cell in its 8×8 grid.
    pub texture_index: u32,
    /// Position on the displayed map, UV from its top-left.
    pub uv: (f32, f32),
}

/// What a landmark depends on besides the displayed map, which the host pushes when it changes:
/// an `AreaPOI.dbc` row past its exploration and world-state gates, or the guard-directions
/// marker. The setter projects each onto the selection it stores (`0x4a6819`, `0x4a69c7`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapLandmarkSource {
    pub name: String,
    pub description: String,
    /// The map id the position is on, the row's `ContinentID`.
    pub map: u32,
    /// The world `(x, y)`.
    pub pos: (f32, f32),
    /// The `textureIndex` at each [`WorldMapLevel`], `None` where the row's level flag drops it.
    pub icons: [Option<u32>; 3],
}

/// The displayed level the landmark gates branch on, from the selection cells `[0x84506c]`,
/// `[0x845070]` and `[0x845074]`. An instance map is `Zone`: both gates treat it as zone level
/// (`0x4a79de`; `0x4a8856`/`0x4a885f` fall through to `0x4a8868`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WorldMapLevel {
    /// Both continents on one sheet (the reference's `continent == -1`).
    World,
    /// One continent, no zone selected (`continent >= 0, zone == -1`).
    Continent,
    /// One zone (`continent >= 0, zone >= 0`), or an instance map (`continent == -2`).
    Zone,
}

impl WorldMapLevel {
    /// From the engine's selection, the 1-based `(continent, zone)` with 0 for whole plus the
    /// direct area, which is read first because it shares the world sheet's `(0, 0)`.
    pub fn of((continent, zone, direct): (u32, u32, Option<u32>)) -> Self {
        match (continent, zone, direct) {
            (_, _, Some(_)) => Self::Zone,
            (0, _, None) => Self::World,
            (_, 0, None) => Self::Continent,
            _ => Self::Zone,
        }
    }
}

/// A sub-area's map art, drawn over the base tiles once any of its explore bits is set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapOverlayView {
    /// The path prefix `Interface\WorldMap\<Zone>\<TexName>`; the Lua appends the piece number.
    pub texture: String,
    pub width: u32,
    pub height: u32,
    /// Placement in the 1002×668 detail frame, pixels from its top-left.
    pub offset_x: u32,
    pub offset_y: u32,
    /// The `AreaTable.dbc` exploreFlag bits that reveal it, any one sufficing; empty never shows.
    pub explore_bits: Vec<u32>,
    /// The DBC's `HitRect*` `(top, left, bottom, right)` in detail-frame pixels, which the
    /// zone-level hover tests with both edges inclusive (`0x4a7ffc..0x4a80ea`).
    pub hit_rect: (u32, u32, u32, u32),
    /// The hover name: the `AreaTable.dbc` name of the first area slot only (`0x4a7fa0` reads
    /// `+0x8`); `None` walks past the overlay as if the cursor were outside.
    pub area_name: Option<String>,
}

/// One continent; its 1-based position is the Lua continent index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapContinentView {
    /// `Map.dbc`'s localized MapName, the dropdown label (`0x4a65a0`), not the art folder.
    pub name: String,
    pub map_file: String,
    /// The rect on the world sheet in UV `(u0, v0, u1, v1)`, from the `WorldMapContinent` tile
    /// bounds (`0x4a5d00`); a world-level hover or click takes the first that holds it.
    pub world_rect: (f32, f32, f32, f32),
    /// The `WorldMapArea` loc rect the cell law un-lerps a hover or click through.
    pub loc_rect: (f32, f32, f32, f32),
    /// The `WorldMapContinent.dbc` row of the continent's map, which seats its world-level
    /// highlight (`0x4a82c6`); `None` when the map has none.
    pub sheet: Option<WorldMapSheetRow>,
    /// The 128×128 area bitmap (`<Continent>.zmp`, read at `0x4a5feb`) as 1-based indices into
    /// [`Self::zones`], 0 for none; empty when no bitmap ships, leaving hover and click inert.
    pub zone_grid: Vec<u16>,
    pub zones: Vec<WorldMapZoneView>,
}

/// A continent's place on the world sheet: the `WorldMapContinent.dbc` fields the world-level
/// highlight reads (`0x4a82ed`, `0x4a8407`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldMapSheetRow {
    /// The ADT tile bounds `(left, right, top, bottom)`, both ends inclusive.
    pub tiles: (u32, u32, u32, u32),
    /// `OffsetX` and `OffsetY`, in sheet tiles.
    pub offset: (f32, f32),
    pub scale: f32,
}

/// The `(x, y)` of `ProcessMapClick` (`0x4a7f30`) and `UpdateMapHighlight` (`0x4a7fa0`): both
/// `lua_isnumber`-gated (`0x4a7f3e`, `0x4a7f4e`; `0x4a7fb0`, `0x4a7fc4`) and read as floats
/// (`0x6f3620`), else the binding's own usage text (`0x845438`, `0x845458`), no receiver named.
fn map_point(lua: &Lua, x: Value, y: Value, usage: &str) -> mlua::Result<(f32, f32)> {
    match (lua.coerce_number(x)?, lua.coerce_number(y)?) {
        (Some(x), Some(y)) => Ok((x as f32, y as f32)),
        _ => Err(mlua::Error::runtime(usage)),
    }
}

/// The `0x4a6ec0` cell law: clamp the UV, un-lerp through the loc rect to world coordinates,
/// scale by `0x806544` (1/(64·533.33)), range-check, and index `col - row·128`, `row` being
/// truncated from the negated axis and so `<= 0`.
fn area_grid_cell(loc: (f32, f32, f32, f32), u: f32, v: f32) -> Option<usize> {
    const K: f32 = 2.929_687_6e-5;
    let (left, right, top, bottom) = loc;
    let clamp01 = |p: f32| {
        if p >= 1.0 {
            1.0
        } else if p >= 0.0 {
            p
        } else {
            0.0
        }
    };
    let (u, v) = (clamp01(u), clamp01(v));
    let span_u = left - right;
    let span_v = top - bottom;
    if span_u == 0.0 || span_v == 0.0 {
        return None;
    }
    let f1 = 0.5 - ((1.0 - u) * span_u + right) * K;
    let f2 = 0.5 - ((1.0 - v) * span_v + bottom) * K;
    if !(0.0..=1.0).contains(&f1) || !(0.0..=1.0).contains(&f2) {
        return None;
    }
    let col = (f1 * 128.0) as i32; // __ftol: truncate toward zero
    let row = (f2 * -128.0) as i32;
    usize::try_from(col - row * 128)
        .ok()
        .filter(|&i| i < 128 * 128)
}

/// The 1-based zone or city under a hover or click: the continent's one grid, windowed by its own
/// loc rect at continent level and by the displayed zone's at zone level (`0x4a6ec0`).
fn grid_area(state: &WorldMapState, u: f32, v: f32) -> Option<u16> {
    // An instance map has no grid (`0x4a6ec0` opens `cmp esi,-2; je 0x4a70ed`); tested apart from
    // `c == 0`, which the world sheet shares.
    if state.direct_area.is_some() {
        return None;
    }
    let (c, z) = state.selection;
    if c == 0 {
        return None;
    }
    let cont = state.continents.get(c as usize - 1)?;
    if cont.zone_grid.is_empty() {
        return None;
    }
    let rect = if z == 0 {
        cont.loc_rect
    } else {
        cont.zones.get(z as usize - 1)?.loc_rect
    };
    let cell = area_grid_cell(rect, u, v)?;
    match cont.zone_grid.get(cell).copied().unwrap_or(0) {
        0 => None,
        zi => Some(zi),
    }
}

/// `GetMapInfo`'s second value (`0x4a6d50`): `ftol(H * 1002 / W)` of the displayed map's span, the
/// `WorldMapContinent` tile counts for a continent, the loc rect for a zone; 0 for a span of zero
/// width or height (`0x4a6e2e`-`0x4a6e3e`), the world sheet and an instance map, whose map id no
/// `WorldMapContinent` row carries (`0x4a6dc2`-`0x4a6df2`).
fn texture_height(wm: &WorldMapState) -> u32 {
    let (c, z) = wm.selection;
    let Some(cont) = wm
        .direct_area
        .is_none()
        .then_some(c)
        .and_then(|c| wm.continents.get(usize::try_from(c).ok()?.checked_sub(1)?))
    else {
        return 0;
    };
    let (w, h) = match z.checked_sub(1).and_then(|n| cont.zones.get(n as usize)) {
        Some(zone) => {
            let (left, right, top, bottom) = zone.loc_rect;
            (
                f64::from(left) - f64::from(right),
                f64::from(top) - f64::from(bottom),
            )
        }
        None => {
            let Some(sheet) = cont.sheet else {
                return 0;
            };
            let (left, right, top, bottom) = sheet.tiles;
            let tiles =
                |lo: u32, hi: u32| f64::from((hi as i32).wrapping_sub(lo as i32).wrapping_add(1));
            (tiles(left, right), tiles(top, bottom))
        }
    };
    if w == 0.0 || h == 0.0 {
        return 0;
    }
    binding_abi::ftol(h * 1002.0 / w) as u32
}

/// `GetMapInfo`'s third value (`0x4a7e69`-`0x4a7e9a`): the height with its low byte rounded up
/// to a power of two, the bytes above kept; a low byte of 0 or a power of two stays.
fn pot_height(height: u32) -> u32 {
    let low = height & 0xff;
    let rounded = if low.is_power_of_two() || low == 0 {
        low
    } else {
        low.next_power_of_two()
    };
    height - low + rounded
}

/// The client's power-of-two round-up (`0x4a833c`).
fn next_pow2(n: i64) -> i64 {
    let mut p = 1i64;
    while p < n {
        p <<= 1;
    }
    p
}

/// `GetPlayerMapPosition`'s read of the unit it projects (`0x4a7870`), by guid, through the lent
/// host as of the call: a player object the manager holds (`0x4a78ae`, typemask 0x10) at its
/// position (`0x4a78c1`) under the active player's map (`0x4a78e2` → `0x5ea700`); else the group's
/// record of it (`0x4a78fd` → `0x496400`), unless its status has bit 0x20 (`0x4a7906`), at its
/// position words (`0x4a7929`, `0x4a792d`) under the map its zone's `AreaTable` row names
/// (`0x4a790c`-`0x4a7934`). `None` for neither, whose position is (0, 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitMapPositionQuery(pub u64);

/// A unit's world position and the map id `0x4a7360` projects it under.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitMapPosition {
    pub map: u32,
    pub x: f32,
    pub y: f32,
}

impl super::live::LiveQuery for UnitMapPositionQuery {
    type Answer = Option<UnitMapPosition>;
}

/// `GetCorpseMapPosition`'s read of the corpse cache at the call (`0x4a86df` → `0x4a7960` →
/// `0x492090`): the display map `0xb4e31c` and the position `0xb4e284`-`0xb4e28c` the corpse
/// query's answer stored, `None` with none cached. The position projects under the display map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CorpseMapPointQuery;

impl super::live::LiveQuery for CorpseMapPointQuery {
    type Answer = Option<UnitMapPosition>;
}

/// What the setter `0x4a67a0` reads as it builds, through the lent host: the active player's
/// explored bytes the overlay and landmark passes test (`0x4a9a40`, at `0x4a68bf` and
/// `0x4a6bfa`), and the landmark sources off the `AreaPOI` rows, the world states and the gossip
/// marker (`0x4a6819`-`0x4a69c7`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapSetterQuery;

/// The resolver's answer for the active player (`0x4a6650`): its `(continent, zone)`, and its
/// instance map's `WorldMapArea` row.
pub type PlayerMapSelection = (Option<(u32, u32)>, Option<u32>);

/// [`MapSetterQuery`]'s answer, each half `None` where the host lacks it (no active player, no
/// map data), which leaves what the VM holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapSetterReads {
    pub explored: Option<Vec<u32>>,
    pub sources: Option<Vec<WorldMapLandmarkSource>>,
    /// The resolver's answer for the active player now, off its map and the zone the last commit
    /// stored (`0xb4e314`), which `0x494780` stores before it signals the zone events.
    pub player: Option<PlayerMapSelection>,
}

impl super::live::LiveQuery for MapSetterQuery {
    type Answer = MapSetterReads;
}

/// Store what the lent host answers of the setter's reads, ahead of a build: with no host, the
/// VM's own copies stand.
fn read_setter_inputs(lua: &Lua, model: &mut Model) {
    let Some(reads) = super::live::ask(lua, &MapSetterQuery) else {
        return;
    };
    if let Some(explored) = reads.explored {
        model.worldmap.explored = explored;
    }
    if let Some(sources) = reads.sources {
        model.worldmap.landmark_sources = sources;
    }
    if let Some((zone, direct)) = reads.player {
        model.worldmap.player_zone = zone;
        model.worldmap.player_direct_area = direct;
    }
}

/// The engine-side world-map state: the pushed catalog and feed, and the selection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldMapState {
    /// The catalog, pushed once at startup; until then every binding answers as at world level.
    pub continents: Vec<WorldMapContinentView>,
    /// The orphan list the reference's catalog builder also fills (`0x4a6130`, `0x4a61c9`): each
    /// `WorldMapArea` row with `areaID != 0` on no continent's map, the three battlegrounds.
    pub direct_areas: Vec<(u32, WorldMapZoneView)>,
    /// The displayed `(continent, zone)`, `(0, 0)` the world sheet, unless [`Self::direct_area`].
    pub selection: (u32, u32),
    /// An instance map's `WorldMapArea` row id: the reference's third selection cell `[0x845074]`
    /// beside continent `[0x84506c]` (then -2) and zone `[0x845070]`. The setter `0x4a67a0` keeps
    /// it exclusive with the pair (`0x4a67c1`, `0x4a67ea`); [`store_selection`] is the one writer.
    pub direct_area: Option<u32>,
    /// The player's `(continent, zone)`, where `SetMapToCurrentZone` lands.
    pub player_zone: Option<(u32, u32)>,
    /// The resolver's orphan leg, the `WorldMapArea` row id on the player's map. `0x4a6650`
    /// reaches it only when its continent loop misses (`0x4a66c3`), so at most one is set.
    pub player_direct_area: Option<u32>,
    /// The player's position on the displayed map as the frame's projection left it, which the
    /// arrows draw at; `None` is off it. `GetPlayerMapPosition` reads it only with no host to ask.
    pub player_uv: Option<(f32, f32)>,
    /// The arrow frames' wrapper ids, built once per session; `None` until created.
    pub arrow_world: Option<u32>,
    pub arrow_mini: Option<u32>,
    /// The facing of the object the camera follows, radians, 0 north, counterclockwise-positive,
    /// `None` where it does not resolve; `UpdateWorldMapArrowFrames` turns the arrows.
    pub followed_facing: Option<f32>,
    /// `PLAYER_EXPLORED_ZONES_1`, 64 words, bit n being `AreaTable.dbc` exploreFlag n, as the
    /// setter's last run or the explored bytes' watcher read them.
    pub explored: Vec<u32>,
    /// What the landmark list is built from, as the setter's last run read it through the host
    /// ([`MapSetterQuery`]) or the host's own run handed it.
    pub landmark_sources: Vec<WorldMapLandmarkSource>,
    /// The displayed map's landmarks, built from the sources whenever the selection is stored.
    pub landmarks: Vec<WorldMapLandmarkView>,
}

fn explored_bit(explored: &[u32], n: u32) -> bool {
    explored
        .get((n / 32) as usize)
        .is_some_and(|w| w & (1 << (n % 32)) != 0)
}

/// The f32 reciprocals `0x4a7fa0` scales a hit rect's detail-frame pixels by (`fild`, `fmul`,
/// `fstp dword`) to meet the normalized cursor, so the edges are f32.
const OVERLAY_RECIP_X: f32 = 1.0 / 1002.0;
const OVERLAY_RECIP_Y: f32 = 1.0 / 668.0;

/// The zone-level overlay pre-search (`0x4a7ffc..0x4a80ea`): the first revealed overlay whose hit
/// rect holds the cursor, edges inclusive, names its first area; a zero-width rect or a NaN cursor
/// never hits, and a nameless overlay is walked past. The list is the revealed one (`[0xb6e630]`,
/// built by `0x4a6ad9`, gated at `0x4a6bfa`), so a fogged sub-area has no name.
fn overlay_hover(state: &WorldMapState, x: f32, y: f32) -> Option<String> {
    revealed_overlays(state).into_iter().find_map(|o| {
        let (top, left, bottom, right) = o.hit_rect;
        let (xlo, xhi) = (
            left as f32 * OVERLAY_RECIP_X,
            right as f32 * OVERLAY_RECIP_X,
        );
        let (ylo, yhi) = (
            top as f32 * OVERLAY_RECIP_Y,
            bottom as f32 * OVERLAY_RECIP_Y,
        );
        let inside = xhi - xlo != 0.0
            && yhi - ylo != 0.0
            && (xlo..=xhi).contains(&x)
            && (ylo..=yhi).contains(&y);
        if inside {
            o.area_name.clone()
        } else {
            None
        }
    })
}

/// What `UpdateMapHighlight` answers for a cursor at map UV `(x, y)` under the current selection.
enum Hover {
    Highlight {
        name: String,
        file: String,
        tex_pct: (f64, f64),
        texture: (f64, f64),
        scroll: (f64, f64),
    },
    Name(String),
    Miss,
}

/// The continent-level highlight (`0x4a81de` → `0x4a822a`): the zone's art folder, drawn as
/// `<file>\<file>Highlight`, and the coords seating it over the zone's rect in the client's mixed
/// f32 and f64.
fn continent_hover(cont: &WorldMapContinentView, zone: &WorldMapZoneView) -> Option<Hover> {
    let (cl, cr, ct, cb) = cont.loc_rect;
    let (zl, zr, zt, zb) = zone.loc_rect;
    let (w, h) = (zl - zr, zt - zb);
    let (cont_w, cont_h) = (cl - cr, ct - cb);
    if w == 0.0 || h == 0.0 || cont_w == 0.0 || cont_h == 0.0 {
        return None;
    }
    let recip_x = 1.0f32 / cont_w;
    let recip_y_f32 = 1.0f32 / cont_h;
    let texture_x = f64::from(recip_x * w);
    let texture_y = (1.0f64 / f64::from(cont_h)) * f64::from(h);
    let scroll_x = f64::from(recip_x * (cl - zl));
    let scroll_y = f64::from(recip_y_f32 * (ct - zt));
    // texPctY = dim / potdim, dim = __ftol(h·128 / w).
    let dim = ((h * 128.0) / w) as i64;
    let potdim = next_pow2(dim);
    let tex_pct_y = if potdim > 0 {
        dim as f64 / potdim as f64
    } else {
        0.0
    };
    Some(Hover::Highlight {
        name: zone.name.clone(),
        file: zone.map_file.clone(),
        tex_pct: (1.0, tex_pct_y),
        texture: (texture_x, texture_y),
        scroll: (scroll_x, scroll_y),
    })
}

/// The 1-based continent whose sheet rect holds `(x, y)`, edges inclusive, the first in catalog
/// order: the world-level leg of the hover (`0x4a7639`) and of the click (`0x4a755a`).
fn sheet_continent(wm: &WorldMapState, x: f32, y: f32) -> Option<u32> {
    wm.continents
        .iter()
        .position(|cont| {
            let (u0, v0, u1, v1) = cont.world_rect;
            (u0..=u1).contains(&x) && (v0..=v1).contains(&y)
        })
        .map(|i| i as u32 + 1)
}

/// The world-level highlight (`0x4a81de` → `0x4a825b` → `0x4a83b9`): the continent's `Map.dbc`
/// name and art folder, drawn as `<file>\<file>Highlight`. The texture's long side is the tile
/// rect's longer one, the other in proportion; the quad is the continent's sheet rect, recomputed
/// from its `WorldMapContinent` row (`0x4a8407`) by the builder's law (`0x4a5f42`).
fn world_hover(cont: &WorldMapContinentView) -> Hover {
    // `[0x8029d4]`, 2^-22: a loc rect of four near-zeros is a miss (`0x4a81de..0x4a8224`).
    const EPS: f32 = f32::from_bits(0x3480_0000);
    // `[0x806528]` = 1/62.625 and `[0x806524]` = 1/41.75, the sheet's tile spans.
    const K_U: f64 = f32::from_bits(0x3c82_cf75) as f64;
    const K_V: f64 = f32::from_bits(0x3cc4_3730) as f64;
    let (l, r, t, b) = cont.loc_rect;
    if [l, r, t, b].iter().all(|v| v.abs() < EPS) {
        return Hover::Miss;
    }
    // The tile counts, 64 by 64 with no row (`0x4a82a2`), and the quad zero (`0x4a8401`).
    let count = |lo: u32, hi: u32| (hi as i32).wrapping_sub(lo as i32).wrapping_add(1) as f32;
    let (w, h) = cont.sheet.map_or((64.0, 64.0), |row| {
        let (left, right, top, bottom) = row.tiles;
        (count(left, right), count(top, bottom))
    });
    // `0x4a83b9`: the strictly longer axis is 1.0.
    let tex_pct = if w > h {
        (1.0, f64::from(h) / f64::from(w))
    } else {
        (f64::from(w) / f64::from(h), 1.0)
    };
    let (texture, scroll) = cont.sheet.map_or(((0.0, 0.0), (0.0, 0.0)), |row| {
        let s = f64::from(row.scale);
        // The top-left corner in sheet tiles, stored as f32 (`0x4a8428`, `0x4a843e`).
        let corner = |tile: u32, base: f64, offset: f32| {
            (f64::from(tile as i32) * s + (base - 32.0 * s) + f64::from(offset)) as f32
        };
        let x = corner(row.tiles.0, 31.3125, row.offset.0);
        let y = corner(row.tiles.2, 20.875, row.offset.1);
        (
            (f64::from(w) * s * K_U, f64::from(h) * s * K_V),
            (f64::from(x) * K_U, f64::from(y) * K_V),
        )
    });
    Hover::Highlight {
        name: cont.name.clone(),
        file: cont.map_file.clone(),
        tex_pct,
        texture,
        scroll,
    }
}

/// `0x4a7fa0`'s level dispatch. World level: the continent under the cursor (`0x4a7639`), lit.
/// Continent level: the grid's zone highlights. Zone level: the overlay pre-search, then the grid
/// through the displayed zone's rect (`0x4a7620`), naming a neighbour but never the displayed
/// zone, name only (`0x4a812e`).
fn hover(wm: &WorldMapState, x: f32, y: f32) -> Hover {
    // An instance map resolves no area (`0x4a7620` opens `cmp esi,-2; je 0x4a76d7`).
    if wm.direct_area.is_some() {
        return Hover::Miss;
    }
    let (c, z) = wm.selection;
    if c == 0 {
        return sheet_continent(wm, x, y)
            .and_then(|ci| wm.continents.get(ci as usize - 1))
            .map_or(Hover::Miss, world_hover);
    }
    let Some(cont) = wm.continents.get(c as usize - 1) else {
        return Hover::Miss;
    };
    if z != 0 {
        if let Some(name) = overlay_hover(wm, x, y) {
            return Hover::Name(name);
        }
        return match grid_area(wm, x, y) {
            Some(zi) if u32::from(zi) != z => cont
                .zones
                .get(zi as usize - 1)
                .map_or(Hover::Miss, |zone| Hover::Name(zone.name.clone())),
            _ => Hover::Miss,
        };
    }
    grid_area(wm, x, y)
        .and_then(|zi| cont.zones.get(zi as usize - 1))
        .and_then(|zone| continent_hover(cont, zone))
        .unwrap_or(Hover::Miss)
}

/// The direct area's row by id, bound-checked as the reference's `[0xc0d5bc]` lookup is
/// (`0x4a6d24`); an id no row carries is `None`, its NULL.
fn direct_row(state: &WorldMapState) -> Option<&WorldMapZoneView> {
    let id = state.direct_area?;
    state
        .direct_areas
        .iter()
        .find(|(row_id, _)| *row_id == id)
        .map(|(_, row)| row)
}

/// The displayed zone's or instance map's row; `0x4a67a0` keys the -2 state's overlays by
/// `[0x845074]`, so an instance map's pass the same explored-bit gate.
fn current_zone(state: &WorldMapState) -> Option<&WorldMapZoneView> {
    if state.direct_area.is_some() {
        return direct_row(state);
    }
    let (c, z) = state.selection;
    if c == 0 || z == 0 {
        return None;
    }
    state
        .continents
        .get(c as usize - 1)?
        .zones
        .get(z as usize - 1)
}

/// The displayed zone's revealed overlays in catalog order, the i-th `GetMapOverlayInfo(i)`.
fn revealed_overlays(state: &WorldMapState) -> Vec<&WorldMapOverlayView> {
    current_zone(state)
        .map(|zone| {
            zone.overlays
                .iter()
                .filter(|o| {
                    o.explore_bits
                        .iter()
                        .any(|&b| explored_bit(&state.explored, b))
                })
                .collect()
        })
        .unwrap_or_default()
}

impl super::UiScript {
    /// Pushes the catalog at the interface load, with no signal: the reference builds its lists
    /// in `CGGameUI::InitializeGame` (`0x48f5d1` → `0x4a5d00`), which signals nothing.
    pub fn set_world_map_catalog(&mut self, continents: Vec<WorldMapContinentView>) {
        self.model_mut().worldmap.continents = continents;
    }

    /// Pushes the orphan list beside the catalog, both filled in one walk (`0x4a5d00`), with no
    /// signal.
    pub fn set_world_map_direct_areas(&mut self, direct_areas: Vec<(u32, WorldMapZoneView)>) {
        self.model_mut().worldmap.direct_areas = direct_areas;
    }

    /// Pushes the resolver's orphan leg; the continent leg rides [`Self::set_world_map_feed`].
    pub fn set_world_map_player_direct_area(&mut self, direct_area: Option<u32>) {
        self.model_mut().worldmap.player_direct_area = direct_area;
    }

    /// Pushes the discovery bitset from outside a session (a capture's fixture, a test); a change
    /// queues `WORLD_MAP_UPDATE` so an open map fills in.
    pub fn set_world_map_explored(&mut self, explored: Vec<u32>) {
        let mut model = self.model_mut();
        if model.worldmap.explored != explored {
            model.worldmap.explored = explored;
            model.queue_event("WORLD_MAP_UPDATE", Vec::new());
        }
    }

    /// The explored bytes' watcher (`0x4a6460` → `0x4a6477` → `0x4a67a0`, armed by `0x4a6430`) as
    /// it runs in the update packet's notify pass. The setter re-selects the map it already shows:
    /// the overlays follow the new bits, and the landmark list is rebuilt from `sources` when the
    /// host has them, the bits gating its rows (`0x4a6890`-`0x4a68f3`). Then it signals
    /// `WORLD_MAP_UPDATE` in place (`0x4a6ce4`), once, whether or not the shown art moved.
    pub fn world_map_explored_changed(
        &mut self,
        explored: Vec<u32>,
        sources: Option<Vec<WorldMapLandmarkSource>>,
    ) {
        {
            let mut model = self.model_mut();
            model.worldmap.explored = explored;
            if let Some(sources) = sources {
                model.worldmap.landmark_sources = sources;
            }
            model.worldmap.landmarks = build_landmarks(&model);
        }
        self.fire_event("WORLD_MAP_UPDATE", Vec::new());
    }

    /// Pushes the landmark sources and rebuilds the displayed map's list from them; a change to
    /// the list queues `WORLD_MAP_UPDATE` to re-seat it.
    pub fn set_world_map_landmark_sources(&mut self, sources: Vec<WorldMapLandmarkSource>) {
        let mut model = self.model_mut();
        if model.worldmap.landmark_sources == sources {
            return;
        }
        model.worldmap.landmark_sources = sources;
        refresh_landmarks(&mut model);
    }

    /// The map setter `0x4a67a0` re-run over the map it shows by the gossip marker's set
    /// (`0x6dac93`) and its clears in the minimap's update, at the deadline (`0x6d9411`) and on
    /// arrival (`0x6d9a4c`): the explored bytes are read as it runs (`0x4a6bf4`), the landmark
    /// list is rebuilt from `sources` when the host has them, then `WORLD_MAP_UPDATE` signals in
    /// place (`0x4a6ce4`), whether or not the list moved.
    pub fn world_map_landmarks_changed(&mut self, sources: Option<Vec<WorldMapLandmarkSource>>) {
        {
            let lua = self.lua.clone();
            let mut model = self.model_mut();
            read_setter_inputs(&lua, &mut model);
            if let Some(sources) = sources {
                model.worldmap.landmark_sources = sources;
            }
            model.worldmap.landmarks = build_landmarks(&model);
        }
        self.fire_event("WORLD_MAP_UPDATE", Vec::new());
    }

    /// [`Self::set_world_map_landmark_sources`] with nothing queued: the rebuild a world-state
    /// packet makes, which signals `WORLD_MAP_UPDATE` itself at the packet's place (`0x48fa0d`
    /// into `0x4a6cdf`). The setter's run reads the explored bytes as it builds (`0x4a6bf4`).
    pub fn rebuild_world_map_landmarks(&mut self, sources: Vec<WorldMapLandmarkSource>) {
        let lua = self.lua.clone();
        let mut model = self.model_mut();
        read_setter_inputs(&lua, &mut model);
        model.worldmap.landmark_sources = sources;
        model.worldmap.landmarks = build_landmarks(&model);
    }

    /// Pushes the per-frame feed: the player's zone, its projected position, which the arrows draw
    /// at, and the facing of the object the camera follows.
    pub fn set_world_map_feed(
        &mut self,
        player_zone: Option<(u32, u32)>,
        player_uv: Option<(f32, f32)>,
        followed_facing: Option<f32>,
    ) {
        let mut model = self.model_mut();
        model.worldmap.player_zone = player_zone;
        model.worldmap.player_uv = player_uv;
        model.worldmap.followed_facing = followed_facing;
    }

    /// The selection's three cells, which the app reads each frame to project the feed: continent,
    /// zone, and the direct-area id that overrides them when `Some`. The pair alone reads an
    /// instance map as the world sheet.
    pub fn world_map_selection(&self) -> (u32, u32, Option<u32>) {
        let wm = &self.model_ref().worldmap;
        (wm.selection.0, wm.selection.1, wm.direct_area)
    }

    /// Install the host's world-to-map projection behind `GetWorldLocMapPosition` and the
    /// landmark list, which it rebuilds over the sources the lent host holds now.
    pub fn set_world_loc_projector(&mut self, projector: Box<super::WorldLocFn>) {
        let lua = self.lua.clone();
        let mut model = self.model_mut();
        model.world_loc_projector = Some(projector.into());
        read_setter_inputs(&lua, &mut model);
        refresh_landmarks(&mut model);
    }

    /// Moves the selection from the engine, as the zone updater `0x494780` calls the setter
    /// `0x4a67a0`: a fresh login shows the player's map before any Lua runs, not the world sheet,
    /// whose `GetPlayerMapPosition` is sheet UV (`0x4a7360`). It takes the resolver's whole
    /// answer, orphan leg included, as `0x4947ac` calls `0x4a6650`. Its `WORLD_MAP_UPDATE` is
    /// queued for the next frame's tick (the module's deviation).
    pub fn sync_world_map_to_player_zone(
        &mut self,
        continent: u32,
        zone: u32,
        direct_area: Option<u32>,
    ) {
        let lua = self.lua.clone();
        let mut model = self.model_mut();
        read_setter_inputs(&lua, &mut model);
        select_resolved(&mut model, continent, zone, direct_area);
        model.queue_event("WORLD_MAP_UPDATE", Vec::new());
    }

    /// The map UV at UI point `(x, y)`, or `None` off the art, normalized over `WorldMapButton`
    /// as `WorldMapButton_OnClick` does (WorldMapFrame.lua:287-291). A pure query for the app's
    /// dev map-jump, which must not drill in as the click path does.
    pub fn world_map_uv_at(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let id = self.hit_test(x, y)?;
        let model = self.model_ref();
        let hit = model.id_to_frame.get(&id).copied()?;
        // The button or anything on it: POI icons (WorldMapFrame.lua:178), the player arrow's
        // button and the blips are its children and sit on top.
        let mut fh = hit;
        while model.arena.frame(fh)?.name.as_deref() != Some("WorldMapButton") {
            fh = model.arena.frame(fh)?.parent?;
        }
        let r = model.frame_rect(fh)?;
        let (w, h) = (r.right - r.left, r.top - r.bottom);
        (w > 0.0 && h > 0.0).then(|| ((x - r.left) / w, (r.top - y) / h))
    }
}

/// The one writer of the three selection cells, as the setter `0x4a67a0` is: every leg but
/// `ecx == -2` clears the direct cell (`0x4a67ea`), and that one stores the id (`0x4a67c1`).
/// The landmark list follows the new map (`0x4a6819`); the caller fires `WORLD_MAP_UPDATE`.
fn store_selection(model: &mut Model, selection: (u32, u32), direct_area: Option<u32>) {
    model.worldmap.selection = selection;
    model.worldmap.direct_area = direct_area;
    model.worldmap.landmarks = build_landmarks(model);
}

/// The setter's landmark pass: each source the displayed level admits, projected onto the
/// displayed map, dropped off it or at the near-zero UV (`0x4a6868`/`0x4a687a`, epsilon
/// `[0x8029d4]` = 2^-22), which is how the rows are filtered by continent.
fn build_landmarks(model: &Model) -> Vec<WorldMapLandmarkView> {
    const EPS: f32 = f32::from_bits(0x3480_0000);
    let wm = &model.worldmap;
    let Some(project) = model.world_loc_projector.as_ref() else {
        return Vec::new();
    };
    let selection = (wm.selection.0, wm.selection.1, wm.direct_area);
    let level = WorldMapLevel::of(selection) as usize;
    wm.landmark_sources
        .iter()
        .filter_map(|src| {
            let texture_index = src.icons[level]?;
            let uv = project(selection, src.map, src.pos.0, src.pos.1)?;
            (uv.0.abs() >= EPS || uv.1.abs() >= EPS).then(|| WorldMapLandmarkView {
                name: src.name.clone(),
                description: src.description.clone(),
                texture_index,
                uv,
            })
        })
        .collect()
}

/// Rebuilds the list in place for the stored selection, after an input other than the selection
/// moved; a changed list queues `WORLD_MAP_UPDATE` to re-seat it.
fn refresh_landmarks(model: &mut Model) {
    let landmarks = build_landmarks(model);
    if model.worldmap.landmarks != landmarks {
        model.worldmap.landmarks = landmarks;
        model.queue_event("WORLD_MAP_UPDATE", Vec::new());
    }
}

/// Fires the setter's `WORLD_MAP_UPDATE` in place (`0x4a6ce4` into `SignalEvent`), for a Lua
/// verb that has dropped its model borrow.
fn fire_world_map_update(lua: &Lua) {
    super::tick::fire_event_into(lua, "WORLD_MAP_UPDATE", Vec::new());
}

/// Clamps and stores a continent and zone, clearing the direct area: the tail of `SetMapZoom`,
/// `SetMapToCurrentZone` and `ProcessMapClick`.
fn select(model: &mut Model, continent: i64, zone: i64) {
    let c = continent.clamp(0, model.worldmap.continents.len() as i64) as u32;
    let z = if c == 0 {
        0
    } else {
        let n = model.worldmap.continents[c as usize - 1].zones.len() as i64;
        zone.clamp(0, n) as u32
    };
    store_selection(model, (c, z), None);
}

/// Selects an instance map, `0x4a67a0` with `ecx == -2`: the zone cell goes to -1 (our 0) and the
/// row id is stored unchecked, as every reader bound-checks it ([`direct_row`]).
fn select_direct(model: &mut Model, wma_id: u32) {
    store_selection(model, (0, 0), Some(wma_id));
}

/// Applies the resolver `0x4a6650`'s answer, the tail of `SetMapToCurrentZone` and of the login
/// sync (`0x4947ac`).
fn select_resolved(model: &mut Model, continent: u32, zone: u32, direct_area: Option<u32>) {
    match direct_area {
        Some(id) => select_direct(model, id),
        None => select(model, i64::from(continent), i64::from(zone)),
    }
}

/// Register the world-map globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // GetMapContinents() → the continent names, in index order.
    g.set(
        "GetMapContinents",
        lua.create_function(|lua, ()| {
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            let names: Vec<Value> = model
                .worldmap
                .continents
                .iter()
                .map(|c| Ok(Value::String(lua.create_string(&c.name)?)))
                .collect::<mlua::Result<_>>()?;
            Ok(MultiValue::from_vec(names))
        })?,
    )?;

    // GetMapZones(continent) → the zone names. A negative continent answers none, as `0x4a7d10`'s
    // bound is unsigned (`dec edi; cmp edi,[0xb6e664]; jae`): an instance map's empty zone list is
    // what keeps `WorldMapZoneButton_OnClick` from calling `SetMapZoom(-1, id)`.
    g.set(
        "GetMapZones",
        lua.create_function(|lua, c: Value| {
            // `is-number` else `Usage: GetMapZones(continentIndex)` (`0x8453e4`, `0x4a7d28`).
            let c = i64::from(binding_abi::number_arg(
                lua,
                c,
                "Usage: GetMapZones(continentIndex)",
            )?);
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            let zones = usize::try_from(c)
                .ok()
                .and_then(|c| c.checked_sub(1))
                .and_then(|c| model.worldmap.continents.get(c))
                .map(|cont| cont.zones.as_slice())
                .unwrap_or(&[]);
            let names: Vec<Value> = zones
                .iter()
                .map(|z| Ok(Value::String(lua.create_string(&z.name)?)))
                .collect::<mlua::Result<_>>()?;
            Ok(MultiValue::from_vec(names))
        })?,
    )?;

    // GetCurrentMapContinent() / GetCurrentMapZone(): each cell plus one (`0x4a7ed0`, `0x4a7f00`),
    // so an instance map answers -1 and 0.
    g.set(
        "GetCurrentMapContinent",
        lua.create_function(|lua, ()| {
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            Ok(match model.worldmap.direct_area {
                Some(_) => -1i64,
                None => i64::from(model.worldmap.selection.0),
            })
        })?,
    )?;
    g.set(
        "GetCurrentMapZone",
        lua.create_function(|lua, ()| {
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            Ok(i64::from(model.worldmap.selection.1))
        })?,
    )?;

    g.set(
        "SetMapZoom",
        lua.create_function(|lua, (c, z): (Value, Value)| {
            // `is-number` else `Usage: SetMapZoom(continentIndex [,zoneIndex])` (`0x845408`,
            // `0x4a7dc1`).
            let c = i64::from(binding_abi::number_arg(
                lua,
                c,
                "Usage: SetMapZoom(continentIndex [,zoneIndex])",
            )?);
            // The zone is 0 unless `is-number` passes (`0x4a7df0`-`0x4a7e08`), never raising.
            let z = lua
                .coerce_number(z)?
                .map_or(0, |n| i64::from(binding_abi::ftol(n)));
            {
                let mut model = lua.app_data_mut::<Model>().expect("model app_data");
                read_setter_inputs(lua, &mut model);
                select(&mut model, c, z);
            }
            fire_world_map_update(lua);
            Ok(())
        })?,
    )?;

    // SetMapToCurrentZone(): the resolver's whole answer, orphan leg included (`0x4a7e20` is
    // `call 0x4a6650; xor eax,eax; ret`).
    g.set(
        "SetMapToCurrentZone",
        lua.create_function(|lua, ()| {
            {
                let mut model = lua.app_data_mut::<Model>().expect("model app_data");
                read_setter_inputs(lua, &mut model);
                let (c, z) = model.worldmap.player_zone.unwrap_or((0, 0));
                let direct = model.worldmap.player_direct_area;
                select_resolved(&mut model, c, z, direct);
            }
            fire_world_map_update(lua);
            Ok(())
        })?,
    )?;

    // GetMapInfo() → mapFileName, textureHeight and its power-of-two round (`0x4a7e30`, `mov
    // eax,3`): nil, 0, 0 at world level. The name is the unlocalized art folder (`0x4a6cf0` reads
    // `[row+0xc]`).
    g.set(
        "GetMapInfo",
        lua.create_function(|lua, ()| {
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            let wm = &model.worldmap;
            let file = match (wm.direct_area, wm.selection) {
                // An instance map, by id through the orphan list: `0x4a6cf0`'s `jl 0x4a6d24`
                // sends both negative continents there, and world level's third cell is -1.
                (Some(_), _) => direct_row(wm).map(|row| row.map_file.clone()),
                (None, (0, _)) => None,
                (None, (c, z)) => wm.continents.get(c as usize - 1).map(|cont| match z {
                    0 => cont.map_file.clone(),
                    z => cont
                        .zones
                        .get(z as usize - 1)
                        .map(|zone| zone.map_file.clone())
                        .unwrap_or_else(|| cont.map_file.clone()),
                }),
            };
            let file = match file {
                Some(f) => Value::String(lua.create_string(&f)?),
                None => Value::Nil,
            };
            let height = texture_height(wm);
            Ok((file, i64::from(height), i64::from(pot_height(height))))
        })?,
    )?;

    // GetWorldLocMapPosition(continent, x, y) (`0x4a88f0`): a world position on the displayed
    // map, through the projection `GetCorpseMapPosition` uses (`0x4a7360`). The first argument is
    // the position's map id, however the usage names it (`0x4a7320` matches it against
    // `WorldMapContinent.dbc`'s map ids); x and y narrow to f32. Each argument must be a number,
    // else the usage raises; off the displayed map the answer is (0, 0). No stock caller.
    g.set(
        "GetWorldLocMapPosition",
        lua.create_function(|lua, (map, x, y): (Value, Value, Value)| {
            const USAGE: &str = "Usage: GetWorldLocMapPosition(continent, x, y)";
            let (Some(map), Some(x), Some(y)) = (
                lua.coerce_number(map)?,
                lua.coerce_number(x)?,
                lua.coerce_number(y)?,
            ) else {
                return Err(mlua::Error::RuntimeError(USAGE.into()));
            };
            // The truncating cast, then the map id compared as an unsigned dword.
            let map = map as i64 as i32 as u32;
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            let wm = &model.worldmap;
            let selection = (wm.selection.0, wm.selection.1, wm.direct_area);
            let (u, v) = model
                .world_loc_projector
                .as_ref()
                .and_then(|project| project(selection, map, x as f32, y as f32))
                .unwrap_or((0.0, 0.0));
            Ok((f64::from(u), f64::from(v)))
        })?,
    )?;

    // GetCorpseMapPosition() → map UV, or (0, 0), which WorldMapFrame.lua:445 hides (`0x4a86d0`):
    // the corpse cache read at the call ([`CorpseMapPointQuery`]) projected onto the displayed map
    // under its display map (`0x4a79a4` → `0x4a7360`). With no host to ask, no corpse.
    g.set(
        "GetCorpseMapPosition",
        lua.create_function(|lua, ()| {
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            let wm = &model.worldmap;
            let selection = (wm.selection.0, wm.selection.1, wm.direct_area);
            let (x, y) = super::live::ask(lua, &CorpseMapPointQuery)
                .flatten()
                .and_then(|at| {
                    let project = model.world_loc_projector.as_ref()?;
                    project(selection, at.map, at.x, at.y)
                })
                .unwrap_or((0.0, 0.0));
            Ok((f64::from(x), f64::from(y)))
        })?,
    )?;

    // GetPlayerMapPosition(unit) → map UV, or (0, 0) off the map (`0x4a8610`): a string or number
    // else the usage line (`0x4a861e`, `0x4a8627`), the token's guid through `GetGUIDFromName`
    // (`0x4a8658` → `0x515970`: any case, the `target` hops, "Unknown unit name" raised), and,
    // only for the player (`0x4a8668`), a party member (`0x4a8675` → `0x4e7f70`) or a raid member
    // (`0x4a8681` → `0x4baee0`), the unit's position read at the call (`0x4a8698` → `0x4a7870`,
    // [`UnitMapPositionQuery`]) projected onto the displayed map (`0x4a7360`); anyone else leaves
    // (0, 0). With no host to ask, the player reads the frame's projection and a member (0, 0).
    g.set(
        "GetPlayerMapPosition",
        lua.create_function(|lua, unit: Value| {
            let token =
                binding_abi::string_arg(lua, unit, r#"Usage: GetPlayerMapPosition("player")"#)?;
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            let guid = crate::script::unit::guid_of(lua, &model, &token)?.unwrap_or(0);
            let (guids, wm) = (&model.unit_guids, &model.worldmap);
            let member = || match crate::script::roster_read::live_membership(lua, guid) {
                Some(m) => m.party || m.raid,
                None => guids.party.contains(&guid) || guids.raid.contains(&guid),
            };
            let selection = (wm.selection.0, wm.selection.1, wm.direct_area);
            let (x, y) = if guid != 0 && (guid == guids.player || member()) {
                match super::live::ask(lua, &UnitMapPositionQuery(guid)) {
                    Some(at) => at.and_then(|at| {
                        let project = model.world_loc_projector.as_ref()?;
                        project(selection, at.map, at.x, at.y)
                    }),
                    None => wm.player_uv.filter(|_| guid == guids.player),
                }
            } else {
                None
            }
            .unwrap_or((0.0, 0.0));
            Ok((f64::from(x), f64::from(y)))
        })?,
    )?;

    // ProcessMapClick(x, y) (`0x4a7f30`): at world level the first continent whose sheet rect
    // holds the click (`0x4a755a`); otherwise the zone or city under it through the displayed
    // rect (`0x4a6ec0`), which it drills into.
    g.set(
        "ProcessMapClick",
        lua.create_function(|lua, (x, y): (Value, Value)| {
            let (x, y) = map_point(lua, x, y, "Usage: ProcessMapClick(x, y)")?;
            let target = {
                let model = lua.app_data_ref::<Model>().expect("model app_data");
                let wm = &model.worldmap;
                // An instance map swallows the click (`0x4a7540` opens `cmp esi,-2; je
                // 0x4a760d`), tested first as it shares the world sheet's `continent == 0`.
                if wm.direct_area.is_some() {
                    None
                } else if wm.selection.0 == 0 {
                    sheet_continent(wm, x, y).map(|ci| (i64::from(ci), 0))
                } else {
                    grid_area(wm, x, y).map(|zi| (i64::from(wm.selection.0), i64::from(zi)))
                }
            };
            // Only a hit reaches the setter (`0x4a75bd`, `0x4a7608`).
            if let Some((c, z)) = target {
                {
                    let mut model = lua.app_data_mut::<Model>().expect("model app_data");
                    read_setter_inputs(lua, &mut model);
                    select(&mut model, c, z);
                }
                fire_world_map_update(lua);
            }
            Ok(())
        })?,
    )?;

    // UpdateMapHighlight(x, y) → name, fileName, texPctX, texPctY, textureX, textureY,
    // scrollChildX, scrollChildY (`0x4a7fa0`): eight values always, a nil fileName hiding the quad.
    g.set(
        "UpdateMapHighlight",
        lua.create_function(|lua, (x, y): (Value, Value)| {
            let (x, y) = map_point(lua, x, y, "Usage: UpdateMapHighlight(x, y)")?;
            let hit = {
                let model = lua.app_data_ref::<Model>().expect("model app_data");
                hover(&model.worldmap, x, y)
            };
            let string = |s: &str| Ok::<_, mlua::Error>(Value::String(lua.create_string(s)?));
            Ok(match hit {
                Hover::Highlight {
                    name,
                    file,
                    tex_pct,
                    texture,
                    scroll,
                } => (
                    string(&name)?,
                    string(&file)?,
                    tex_pct.0,
                    tex_pct.1,
                    texture.0,
                    texture.1,
                    scroll.0,
                    scroll.1,
                ),
                Hover::Name(name) => (string(&name)?, Value::Nil, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
                Hover::Miss => (Value::Nil, Value::Nil, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            })
        })?,
    )?;

    g.set(
        "GetNumMapLandmarks",
        lua.create_function(|lua, ()| {
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            Ok(model.worldmap.landmarks.len() as i64)
        })?,
    )?;

    // GetMapLandmarkInfo(i) → name, description, textureIndex, x, y (`0x4a8740`). textureIndex is
    // a row's Icon, or 15 at zone level without `Flags & 0x80` (`0x4a8848`), and the guard
    // marker's packet Icon; an empty description is nil, as `0x6f3890` pushes for a NULL string.
    g.set(
        "GetMapLandmarkInfo",
        lua.create_function(|lua, i: Value| {
            // `is-number` else `Usage: GetMapLandmarkInfo(index)` (`0x8454a0`, `0x4a8757`).
            let i = i64::from(binding_abi::number_arg(
                lua,
                i,
                "Usage: GetMapLandmarkInfo(index)",
            )?);
            let landmark = {
                let model = lua.app_data_ref::<Model>().expect("model app_data");
                usize::try_from(i)
                    .ok()
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| model.worldmap.landmarks.get(i).cloned())
            };
            let Some(l) = landmark else {
                // `0x4a88b3`: nil, nil, 0, 0, 0.
                return Ok(super::binding_abi::tuple(&[
                    None,
                    None,
                    Some(0),
                    Some(0),
                    Some(0),
                ]));
            };
            let description = match l.description.is_empty() {
                true => Value::Nil,
                false => Value::String(lua.create_string(&l.description)?),
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&l.name)?),
                description,
                Value::Integer(i64::from(l.texture_index)),
                Value::Number(f64::from(l.uv.0)),
                Value::Number(f64::from(l.uv.1)),
            ]))
        })?,
    )?;

    // GetNumMapOverlays(): the displayed map's revealed overlays; 0 at world and continent level.
    g.set(
        "GetNumMapOverlays",
        lua.create_function(|lua, ()| {
            let model = lua.app_data_ref::<Model>().expect("model app_data");
            Ok(revealed_overlays(&model.worldmap).len() as i64)
        })?,
    )?;

    // GetMapOverlayInfo(i) → textureName, textureWidth, textureHeight, offsetX, offsetY,
    // mapPointX, mapPointY; mapPointX and mapPointY are 0 on every 5875 row.
    g.set(
        "GetMapOverlayInfo",
        lua.create_function(|lua, i: Value| {
            // `is-number` else `Usage: GetMapOverlayInfo(index)` (`0x84552c`, `0x4a8a1b`).
            let i = i64::from(binding_abi::number_arg(
                lua,
                i,
                "Usage: GetMapOverlayInfo(index)",
            )?);
            let overlay = {
                let model = lua.app_data_ref::<Model>().expect("model app_data");
                usize::try_from(i)
                    .ok()
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| revealed_overlays(&model.worldmap).get(i).cloned().cloned())
            };
            let Some(o) = overlay else {
                // `0x4a8b53`: nil, then six 0.
                return Ok(super::binding_abi::tuple(&[
                    None,
                    Some(0),
                    Some(0),
                    Some(0),
                    Some(0),
                    Some(0),
                    Some(0),
                ]));
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&o.texture)?),
                Value::Integer(i64::from(o.width)),
                Value::Integer(i64::from(o.height)),
                Value::Integer(i64::from(o.offset_x)),
                Value::Integer(i64::from(o.offset_y)),
                Value::Integer(0),
                Value::Integer(0),
            ]))
        })?,
    )?;

    Ok(())
}
