//! The resolution layer assembled for a live mover: `CMovement::ResolveDisplacement` (`0x634040`,
//! benilla-re `systems/collision/resolve.md#substep-loop`) run over a real world query, with the
//! transcribed walk (`0x6367b0`) and fall (`0x635b00`, through the airborne loop `0x635600`)
//! resolvers and their sweeps (`0x632ba0`).
//!
//! The transcription takes what a difftest feeds it, the query's success, the facet counts and the
//! fall drop, as fixed inputs ([`crate::resolve_entry::Boundary`]); here the loop runs the query
//! itself on each substep's swept box (`0x633840`) through [`World`], and the resolvers' sweeps are
//! [`earliest_contact`] over that substep's list. The calls with effects outside the layer come
//! back in [`Resolution`] for the mover to apply.
//!
//! Deviation: the substep's query box is widened by the step probe's reach (its back-off sweep runs
//! up to `max(k·tan 50°, r + 1/720)` away from a wall), where a sweep whose box leaves the cached
//! box makes the reference re-gather (`0x631e70`) and read the new list, because the transcribed
//! walk resolver indexes one list for its whole call. Extra facets change no sweep's answer; a
//! sweep that still leaves the box is counted ([`Resolution::cache_misses`]). A widened list
//! holding no facet of the reference's own box is emptied, since the resolvers branch on an empty
//! list.
//!
//! The free-move resolver (`0x634640`: swimming, flag 0x800) runs over the world list alone
//! (see its deviation).
//!
//! Deviation: a mover on a transport resolves in world space against the deck where it stands this
//! frame, where the reference keeps `+0x10` in the transport's frame and maps the swept box out
//! and every facet in by the transport's matrix (`0x633840`, `0x633f12`), because benilla carries
//! the rider with the deck before the move and re-reads its deck-local pose after it, which for
//! one rigid frame at one instant gives the same contacts up to float rounding.

use crate::resolve_clip::{
    earliest_contact, HitRecord, TraceWorld, MANIFOLD_PLANES, PRISM_FACE_TABLE,
};
use crate::resolve_integrator::{resolve_fall_land, IntegSeam, IntegState, SubstepSweep};
use crate::resolve_modes::{fall_mode_resolve, transport_mode_resolve, TransportSweep};
use crate::resolve_multipass::SweepRes;
use crate::resolve_query::swept_world_query;
use crate::resolve_state::MaskSelectInput;
use crate::resolve_substep::SweepOut;
use crate::resolve_toolkit::{Aabb, Plane};
use crate::resolve_walkmode::{resolve_walk_mode, WalkSeam};

#[inline]
fn f(x: f32) -> f64 {
    f64::from(x)
}

/// `[0x801360]`: 0.001.
const MS_TO_S: f32 = f32::from_bits(0x3a83_126f);
/// `[0x8026bc]`: 2^-20.
const NZ_GATE: f32 = f32::from_bits(0x3580_0000);

/// `[0x80e008]`: tan 50°, the step reach per yard of step height.
const TAN50: f32 = f32::from_bits(0x3f98_8b62);
/// `[0x80dfec]`: 1/720 yd.
const SKIN: f32 = f32::from_bits(0x3ab6_0b61);

/// Flags: falling, swimming, 0x800, the steep-support bit.
const FALLING: u32 = 0x2000;
const FREE_MOVE: u32 = 0x0020_0800;

/// The world query `QueryWorldTriangles` (`0x6721b0`) as the layer calls it.
pub trait World {
    /// Empty `out` and fill it with the facets in the WoW-space box `min..max`, WoW axes; false,
    /// the reference's 0, when the query over the reference's own box `gate` cannot complete (the
    /// world under it is not loaded). `min..max` holds `gate`.
    fn query(
        &mut self,
        gate: ([f32; 3], [f32; 3]),
        min: [f32; 3],
        max: [f32; 3],
        out: &mut Vec<HitRecord>,
    ) -> bool;
}

/// The `CMovement` fields the layer reads and writes (benilla-re `collision/resolve.md`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Body {
    /// Position `+0x10` (the feet), flags `+0x40`, the fall clock `+0x78`, the arc's launch z
    /// `+0x7c` and velocity `+0xa0`, the locked horizontal speed `+0x84` and heading `+0x68`,
    /// `+0x6c`, the direction `+0x5c`, the time since the anchor `+0x58`, the half-width `+0xb0`.
    pub st: IntegState,
    /// Height `+0xb4`.
    pub height: f32,
    /// The steep-support anchor `+0x80`: the z a riser was certified from.
    pub floor: f32,
    /// The step height k (`0x617430`: `+0xb8` for a player-driven unit, else 2.0).
    pub step_height: f32,
    /// `0x5fa550`: a player drives this unit (the walkable limit is cos 50°, else cos 80°).
    pub player_driven: bool,
    /// The hover rise speed `0x7c61b0` (7.0 by default).
    pub hover_rise: f32,
    /// The support point `+0x24`'s neighbour the fall resolver resets (`+0x2c` = 1).
    pub support_pt: [f32; 3],
}

/// Field by field: the transcription's `IntegState` carries no `PartialEq`, and the mover's state
/// that holds a `Body` compares whole.
impl PartialEq for Body {
    fn eq(&self, o: &Self) -> bool {
        let (a, b) = (&self.st, &o.st);
        a.pos == b.pos
            && a.flags == b.flags
            && a.f58 == b.f58
            && a.support == b.support
            && a.f68 == b.f68
            && a.f6c == b.f6c
            && a.f78 == b.f78
            && a.f7c == b.f7c
            && a.f84 == b.f84
            && a.fa0 == b.fa0
            && a.radius == b.radius
            && a.vmax_land == b.vmax_land
            && a.vmax_swim == b.vmax_swim
            && self.height == o.height
            && self.floor == o.floor
            && self.step_height == o.step_height
            && self.player_driven == o.player_driven
            && self.hover_rise == o.hover_rise
            && self.support_pt == o.support_pt
    }
}

/// What one [`resolve`] did, beyond the fields it wrote into [`Body`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Resolution {
    /// Milliseconds resolved (`0x634040`'s return): under the step's when the loop ended early
    /// ([`Self::speed_changed`]), and the caller runs the rest again (`0x616de0`).
    pub ms: u32,
    /// A query failed: the remaining time was not resolved, and `+0x58` lost it (the free advance
    /// `0x615ae0`, reported as skipped time).
    pub gated: bool,
    /// The walk resolver started a fall (`0x7c61f0(0)`), applied to the flags and fall fields.
    pub started_fall: bool,
    /// A fall ended on the ground or by the stall rules (`0x7c6290`, 0x2000 cleared).
    pub landed: bool,
    /// The record, in the last substep's list, of the facet the walk ended on or the fall landed
    /// on (`0x6173b0`'s owner, the ground or transport).
    pub ground_record: Option<usize>,
    /// The current speed `+0x84` changed in a substep, which ended the loop there (`0x63427b`).
    pub speed_changed: bool,
    /// Substeps run.
    pub substeps: u32,
    /// Sweeps whose box left the substep's cached box (see the module's deviation).
    pub cache_misses: u32,
}

/// The query's outcode epsilon, `0x3c9f49f4` (`0x6aaf7c`).
const OUTCODE_EPS: f32 = f32::from_bits(0x3c9f_49f4);

/// Whether the query over `min..max` keeps the triangle `v`: no side of the box has all three
/// vertices outside it by more than the epsilon (`0x6ab036`).
fn in_box(v: &[[f32; 3]; 3], min: [f32; 3], max: [f32; 3]) -> bool {
    let code = |p: &[f32; 3]| {
        let mut c = 0u8;
        for k in 0..3 {
            let lo = ((f(p[k]) - f(min[k])) + f(OUTCODE_EPS)) as f32;
            let hi = ((f(max[k]) - f(p[k])) + f(OUTCODE_EPS)) as f32;
            if lo.is_sign_negative() {
                c |= 1 << (2 * k);
            }
            if hi.is_sign_negative() {
                c |= 2 << (2 * k);
            }
        }
        c
    };
    code(&v[0]) & code(&v[1]) & code(&v[2]) == 0
}

/// The owner row a facet carries (`slide_vel_rows`, the reference's owner id): its record index
/// plus one, as bits, so record 0 is not the zero id.
fn owner_row(idx: usize) -> [f32; 2] {
    [f32::from_bits(idx as u32 + 1), 0.0]
}

fn row_record(row: [f32; 2]) -> Option<usize> {
    (row[0].to_bits() != 0).then(|| row[0].to_bits() as usize - 1)
}

/// The sweep `0x632ba0` from `pos` along `dir` for `dist` over `facets`, with `cache` as the
/// gather's cached box.
fn sweep(
    body: &Body,
    flags: u32,
    pos: &[f32; 3],
    dir: &[f32; 3],
    dist: f32,
    facets: &[HitRecord],
    cache: &mut TraceWorld,
    misses: &mut u32,
) -> (bool, u32, f32, u32, [Plane; 7]) {
    let mask = MaskSelectInput {
        flags,
        pitch: 0.0,
        pred: body.player_driven,
        unit_flag1: false,
        unit_flag2: false,
    };
    let before = (cache.cache_box.min, cache.cache_box.max);
    let mut manifold = [Plane::default(); MANIFOLD_PLANES];
    let (mut count, mut t, mut idx) = (0u32, 0.0f32, 0u32);
    let ok = earliest_contact(
        pos,
        body.st.radius,
        body.height,
        flags,
        false,
        dir,
        dist,
        &mask,
        facets,
        cache,
        &PRISM_FACE_TABLE,
        &mut manifold,
        &mut count,
        &mut t,
        &mut idx,
    );
    if (cache.cache_box.min, cache.cache_box.max) != before {
        *misses += 1;
    }
    (ok, idx, t, count, manifold)
}

/// `CMovement::ResolveDisplacement` (`0x634040`): resolves the displacement `disp` (WoW axes) over
/// `ms` against `world` in substeps, writing the body's fields; `fall_drop(st, ms)` is the drop
/// still due over the next `ms` of the fall (`0x7c6140(+0x78 + ms)`). `facets` is the reused list
/// buffer; it ends holding the last substep's list, which the ground normal refresh reads.
pub fn resolve(
    body: &mut Body,
    disp: [f32; 3],
    ms: i32,
    facets: &mut Vec<HitRecord>,
    world: &mut impl World,
    fall_drop: impl Fn(&IntegState, i32) -> f32,
) -> Resolution {
    let mut out = Resolution::default();
    if ms == 0 || body.st.flags & 0x200f == 0 {
        return out;
    }
    let len =
        ((f(disp[0]) * f(disp[0]) + f(disp[1]) * f(disp[1])) + f(disp[2]) * f(disp[2])).sqrt();
    let speed = (len / (f64::from(ms as u32) * f(MS_TO_S))) as f32;
    let mut unit = [0.0f32; 3];
    // Equal and NaN normalise, as `0x6340bc` does.
    if len.abs() >= f(NZ_GATE) || len.is_nan() {
        let inv = 1.0 / len;
        unit = core::array::from_fn(|k| (inv * f(disp[k])) as f32);
    }

    let mut consumed: i32 = 0;
    let mut cache = TraceWorld {
        cache_box: Aabb::default(),
        solid: Vec::new(),
        liquid: Vec::new(),
        trace_ok: true,
    };

    while body.st.flags & 0x200f != 0 {
        let remaining = ms.wrapping_sub(consumed);
        let offset = consumed;
        let substep_dist = ((f64::from(remaining as u32) * f(MS_TO_S)) * f(speed)) as f32;
        let flags = body.st.flags;
        let drop = if flags & FALLING != 0 {
            fall_drop(&body.st, remaining)
        } else {
            0.0
        };

        // The swept box (`0x633840`), then the query on it.
        let mut q_dir = unit;
        let (_, query_box) = swept_world_query(
            body.st.pos,
            body.st.radius,
            body.height,
            flags,
            true,
            substep_dist,
            drop,
            body.step_height,
            &mut q_dir,
            true,
            None,
            &mut [],
            &mut [],
        );
        // Widened by the step probe's reach: its back-off, rise and forward sweeps leave the
        // reference's box, where it re-gathers (`0x631e70`). A facet a sweep never meets changes
        // nothing, so the wider list answers every sweep as the re-gathered one would.
        let reach = (f(body.step_height) * f(TAN50)).max(f(body.st.radius) + f(SKIN)) as f32
            + body.st.radius;
        let gate = (query_box.min, query_box.max);
        let mut query_box = query_box;
        for k in 0..2 {
            query_box.min[k] -= reach;
            query_box.max[k] += reach;
        }
        query_box.min[2] -= body.step_height;
        query_box.max[2] += body.step_height;
        if !world.query(gate, query_box.min, query_box.max, facets) {
            body.st.f58 = body.st.f58.wrapping_sub(remaining);
            consumed = ms;
            out.gated = true;
            break;
        }
        // The reference's list holds the facets its own box `gate` keeps (the query's outcode
        // test, `0x6ab036`). When the widened list holds none of them, the reference's list is
        // empty: the walk starts a fall at once (`0x6367d4`) and a fall step moves unswept
        // (`0x635b00`), so the widened list must not stand in for it.
        if !facets.iter().any(|h| in_box(&h.basis, gate.0, gate.1)) {
            facets.clear();
        }
        cache.cache_box = query_box;
        out.substeps += 1;
        // A record index names a facet of this substep's list only: a new list drops the old
        // answer, and this substep's resolver gives its own.
        out.ground_record = None;

        let saved_speed = body.st.f84;
        let hit_count = facets.len() as u32;

        let advanced: u32 = if flags & FREE_MOVE != 0 {
            // `0x634640` along the full direction u, sliding on the world list.
            //
            // Deviation: the liquid list `0xc4e564` a swimmer also sweeps is empty, because the
            // caller keeps a swimmer under the water's rest line itself (benilla's surface cap);
            // a liquid pass therefore finds nothing and the move takes its whole length.
            let snapshot = *body;
            let facets_ref: &[HitRecord] = facets;
            let misses = &mut out.cache_misses;
            let mut dir = unit;
            transport_mode_resolve(
                &mut body.st.pos,
                flags,
                None,
                true,
                0,
                false,
                hit_count,
                0,
                remaining,
                substep_dist,
                &mut dir,
                |pos, d, dist, liquid| {
                    if liquid {
                        return TransportSweep {
                            contact: true,
                            idx: 0,
                            t: dist,
                            hit_normal: [0.0; 3],
                        };
                    }
                    let (ok, idx, t, _, _) = sweep(
                        &snapshot, flags, pos, d, dist, facets_ref, &mut cache, misses,
                    );
                    TransportSweep {
                        contact: ok,
                        idx,
                        t,
                        hit_normal: facets_ref.get(idx as usize).map_or([0.0; 3], |h| h.normal),
                    }
                },
            )
        } else if flags & FALLING != 0 {
            let snapshot = *body;
            let facets_ref: &[HitRecord] = facets;
            let misses = &mut out.cache_misses;
            // The facet the last sweep met: on a landing, the floor the fall ended on, whose
            // owner is the ground (a transport's deck boards the mover, `0x6173b0`).
            let last_hit = std::cell::Cell::new(None::<usize>);
            let fall_sweep = |pos: &[f32; 3], dir: &[f32; 3], dist: f32| -> SubstepSweep {
                let (ok, idx, t, count, manifold) = sweep(
                    &snapshot, flags, pos, dir, dist, facets_ref, &mut cache, misses,
                );
                let hit = facets_ref.get(idx as usize).copied().unwrap_or_default();
                if ok && (idx as usize) < facets_ref.len() {
                    last_hit.set(Some(idx as usize));
                }
                let row = if (idx as usize) < facets_ref.len() {
                    owner_row(idx as usize)
                } else {
                    [0.0, 0.0]
                };
                SubstepSweep {
                    sweep: SweepOut {
                        contact: ok,
                        idx,
                        t,
                        count,
                        hit_count,
                    },
                    manifold,
                    hit,
                    row,
                }
            };
            let a = fall_mode_resolve(
                &mut body.st,
                &mut body.support_pt,
                true,
                0,
                false,
                hit_count,
                offset,
                remaining,
                substep_dist,
                &[unit[0], unit[1], 0.0],
                drop,
                body.player_driven,
                &mut IntegSeam::default(),
                fall_sweep,
            );
            if body.st.flags & FALLING == 0 {
                out.landed = true;
                out.ground_record = last_hit.get();
            }
            a
        } else {
            let snapshot = *body;
            let facets_ref: &[HitRecord] = facets;
            let rows: Vec<[f32; 2]> = (0..facets.len()).map(owner_row).collect();
            let mut seam = WalkSeam::default();
            let misses = std::cell::Cell::new(0u32);
            let cache_cell = std::cell::RefCell::new(&mut cache);
            let walk_sweep = |dir: &[f32; 3], dist: f32, pos: &[f32; 3]| -> SweepRes {
                let mut m = misses.get();
                let (contact, idx, t, count, manifold) = sweep(
                    &snapshot,
                    flags,
                    pos,
                    dir,
                    dist,
                    facets_ref,
                    &mut cache_cell.borrow_mut(),
                    &mut m,
                );
                misses.set(m);
                SweepRes {
                    contact,
                    idx,
                    t,
                    count,
                    manifold,
                }
            };
            let fall_land =
                |dir: &[f32; 2], saved: &[f32; 2], drop_h: f32, pos: &[f32; 3]| -> u32 {
                    // `0x635f80` on a copy of the state: it starts its fall (`0x7c61f0(0)`) itself
                    // and restores what it saved, so the walk's own fields are untouched. Its sweeps
                    // run with the started fall's flags.
                    let mut st = snapshot.st;
                    st.pos = *pos;
                    let sweep_flags = (st.flags & 0xfbdf_ffff) | FALLING;
                    let fall_sweep = |p: &[f32; 3], d: &[f32; 3], dist: f32| -> SubstepSweep {
                        let mut m = misses.get();
                        let (ok, idx, t, count, manifold) = sweep(
                            &snapshot,
                            sweep_flags,
                            p,
                            d,
                            dist,
                            facets_ref,
                            &mut cache_cell.borrow_mut(),
                            &mut m,
                        );
                        misses.set(m);
                        SubstepSweep {
                            sweep: SweepOut {
                                contact: ok,
                                idx,
                                t,
                                count,
                                hit_count,
                            },
                            manifold,
                            hit: facets_ref.get(idx as usize).copied().unwrap_or_default(),
                            row: [0.0, 0.0],
                        }
                    };
                    // `CalcDirection` (`0x7c5a20`) for the walk's facing: the heading the frame's
                    // motion already gives `+0x68`, `+0x6c`.
                    let rebuilt = [snapshot.st.f68, snapshot.st.f6c];
                    resolve_fall_land(
                        &mut st,
                        dir,
                        saved,
                        drop_h,
                        rebuilt,
                        snapshot.player_driven,
                        fall_sweep,
                    )
                };
            let a = resolve_walk_mode(
                &mut body.st.pos,
                body.st.radius,
                body.height,
                &mut body.st.flags,
                &mut body.floor,
                remaining,
                substep_dist,
                [unit[0], unit[1]],
                body.step_height,
                body.player_driven,
                body.hover_rise,
                facets_ref,
                hit_count,
                &rows,
                &mut seam,
                walk_sweep,
                fall_land,
            );
            out.cache_misses += misses.get();
            // `seam.begin_move`, the walk's re-anchor (`0x7c5cd0`), has nothing to move here: the
            // caller hands each step's displacement from the position, not from an anchor.
            if let Some(row) = seam.set_facing {
                out.ground_record = row_record(row);
            }
            if seam.start_falling {
                // `0x7c61f0(0)`: clears 0x200000 and 0x4000000, sets 0x2000, zeroes `+0x78`,
                // copies z to `+0x7c` and stores 0 at `+0xa0`.
                body.st.flags = (body.st.flags & 0xfbdf_ffff) | FALLING;
                body.st.f78 = 0;
                body.st.f7c = body.st.pos[2];
                body.st.fa0 = 0.0;
                out.started_fall = true;
            }
            a
        };

        consumed = consumed.wrapping_add(advanced as i32);
        if f(body.st.f84) != f(saved_speed) || f(body.st.f84).is_nan() {
            out.speed_changed = true;
            break;
        }
        if body.st.f58 == 0 && body.st.flags & 0xf != 0 {
            body.st.f58 = ms.wrapping_sub(consumed);
        }
        if consumed >= ms {
            break;
        }
    }
    out.ms = consumed as u32;
    out
}

/// One sweep `0x632ba0` of the body from its position along the unit vector `dir` for `dist` over
/// the facets `world` lists in the swept box, as the mover's probes ask it (a settle, a ground
/// probe): `Some((travel, facet normal))` on a contact, `Some((dist, None))` with nothing met,
/// `None` when the query cannot complete.
pub fn sweep_body(
    body: &Body,
    dir: [f32; 3],
    dist: f32,
    world: &mut impl World,
) -> Option<(f32, Option<[f32; 3]>)> {
    let p = body.st.pos;
    let (r, h) = (body.st.radius, body.height);
    let end = [
        p[0] + dir[0] * dist,
        p[1] + dir[1] * dist,
        p[2] + dir[2] * dist,
    ];
    let min = [
        p[0].min(end[0]) - r - SKIN,
        p[1].min(end[1]) - r - SKIN,
        p[2].min(end[2]) - SKIN,
    ];
    let max = [
        p[0].max(end[0]) + r + SKIN,
        p[1].max(end[1]) + r + SKIN,
        p[2].max(end[2]) + h + SKIN,
    ];
    let mut facets = Vec::new();
    if !world.query((min, max), min, max, &mut facets) {
        return None;
    }
    let mut cache = TraceWorld {
        cache_box: Aabb { min, max },
        solid: Vec::new(),
        liquid: Vec::new(),
        trace_ok: true,
    };
    let mut misses = 0;
    let (ok, idx, t, _, _) = sweep(
        body,
        body.st.flags,
        &p,
        &dir,
        dist,
        &facets,
        &mut cache,
        &mut misses,
    );
    if !ok {
        return None;
    }
    Some((t, facets.get(idx as usize).map(|f| f.normal)))
}
