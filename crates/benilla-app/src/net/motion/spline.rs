//! The server-authored path walk ([`Spline`], `SMSG_MONSTER_MOVE`) and the terrain re-ground
//! that goes with it ([`ground_clamp_creatures`]).

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_protocol::{CreateSpline, EntityKind, MonsterMoveFacing};
use bevy::prelude::*;

use crate::entities::CollisionHeight;
use crate::player::swim_enter_depth;

use super::super::{ActiveMover, GuidIndex, NetEntity, ObjectStore};
use super::facing::{heading_between, resolve_facing, smoothed};
use super::DisplayFacing;

/// A server-dictated path (`SMSG_MONSTER_MOVE`) in raw WoW coordinates, walked at constant speed
/// over `duration` from `start`; present only while the unit is on it.
#[derive(Component, Debug, Clone)]
pub(crate) struct Spline {
    pub(crate) points: Vec<[f32; 3]>,
    pub(crate) start: Instant,
    pub(crate) duration: Duration,
    /// The server's spline id, echoed in `CMSG_MOVE_SPLINE_DONE` when the spline drives our own
    /// body; the server accepts only its newest id (vmangos `MovementHandler.cpp:807`).
    pub(crate) id: u32,
    /// The `FLYING` bit was clear: the 1.12 client zeroes the spline's Δz (`0x616cec`) and takes Z
    /// from the terrain, so [`ground_clamp_creatures`] re-grounds this unit. Flying keeps its Z.
    pub(crate) grounded: bool,
    /// `SPLINEFLAG_RUNMODE`: the 1.12 client's commit `0x7c6a50` passes it to
    /// `CMovement::SetRunMode` (`0x7c71c0`, from `0x7c6ac2`), so a spline without it sets
    /// `MOVEFLAG_WALK_MODE`. Only the body we drive reads it ([`crate::player::server_ride`]); a
    /// creature's gait comes from [`Spline::speed`].
    pub(crate) run_mode: bool,
    /// The transport of a deck path (`SMSG_MONSTER_MOVE_TRANSPORT`), whose points are deck-local:
    /// sampled into the rider's [`crate::transport::TransportRider`] pose, never terrain-clamped.
    pub(crate) deck: Option<u64>,
    /// The packet's final facing, kept on the path as the setters `0x618840` (point), `0x618870`
    /// (target) and `0x6188a0` (angle) keep it on the spline once `0x6187a0` installs one, and
    /// resolved only where the path ends (`0x61a882`): the path writes its tangent until then.
    /// `None` leaves the last leg's direction. The server sets its own orientation there too
    /// (vmangos `MoveSpline.cpp:45-49`).
    pub(crate) final_facing: MonsterMoveFacing,
}

/// The id of a spline the server ended with a stop, owed in `CMSG_MOVE_SPLINE_DONE`. vmangos arms
/// the pending ack for a player or a player-possessed unit (`MoveSplineInit.cpp:131`,
/// `Unit.cpp:9325`) and drops every movement packet from it until an ack carries this id, not the
/// interrupted path's (`MovementHandler.cpp:295`). [`crate::player::server_ride`] consumes it.
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct SplineStopped(pub(crate) u32);

/// A remote unit's mover holds a spline (`CMovement+0xa4`), live or ended: every monster move
/// allocates it, a path's install (`0x6187e0` → `0x7c62c0`) or, for a stop or a path the root
/// refuses, its stop at the point (`0x6020cd` → `0x618750` → `0x619300`), as a create that
/// carries a path does (`0x619387`), and a path's end frees it only for the active player
/// (`0x619de0`, `0x619dff`-`0x619e70`). It forces the next relayed move's apply (`0x618c43`), which frees it
/// (`0x618f43` → `0x7c6310`), as a create without a path does (`0x61940c`).
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct HeldSpline;

impl Spline {
    /// Average speed in yd/s (path length over duration); [`crate::creature_anim`] picks Walk or
    /// Run from it.
    pub(crate) fn speed(&self) -> f32 {
        let length: f32 = self
            .points
            .windows(2)
            .map(|w| {
                let (dx, dy, dz) = (w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]);
                (dx * dx + dy * dy + dz * dz).sqrt()
            })
            .sum();
        length / self.duration.as_secs_f32().max(1e-3)
    }

    /// Elapsed over duration, clamped to `0..=1`; the inspector's motion line reads it.
    pub(crate) fn elapsed_frac(&self) -> f32 {
        (Instant::now()
            .saturating_duration_since(self.start)
            .as_secs_f32()
            / self.duration.as_secs_f32().max(1e-3))
        .clamp(0.0, 1.0)
    }

    /// Raw-WoW position, facing (`None` when vertical) and pitch `asin(dz/len)` at `now`, at
    /// constant speed. Segments are located by chord length here in both modes; the reference
    /// uses the chord on a ground path only and a flying segment's Catmull-Rom length in 20 steps
    /// (`0x454320`, `0x453760`). The evaluator `0x4541b0` lerps a ground path and runs a uniform
    /// Catmull-Rom (`0x453580`) on a flying one.
    pub(crate) fn sample(&self, now: Instant) -> ([f32; 3], Option<f32>, f32) {
        let pts = self.points.as_slice();
        if pts.len() < 2 {
            return (pts.first().copied().unwrap_or([0.0; 3]), None, 0.0);
        }
        let seg = |a: [f32; 3], b: [f32; 3]| {
            let (dx, dy, dz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
            (dx * dx + dy * dy + dz * dz).sqrt()
        };
        let lengths: Vec<f32> = pts.windows(2).map(|w| seg(w[0], w[1])).collect();
        let total: f32 = lengths.iter().sum();
        if total <= f32::EPSILON {
            return (pts[0], None, 0.0);
        }
        let frac = (now.saturating_duration_since(self.start).as_secs_f32()
            / self.duration.as_secs_f32().max(1e-3))
        .clamp(0.0, 1.0);
        let mut want = frac * total;
        for (i, &len) in lengths.iter().enumerate() {
            if want <= len || i + 1 == lengths.len() {
                let t = if len > f32::EPSILON {
                    (want / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (pos, dir) = if self.grounded {
                    let (a, b) = (pts[i], pts[i + 1]);
                    let pos = [
                        a[0] + (b[0] - a[0]) * t,
                        a[1] + (b[1] - a[1]) * t,
                        a[2] + (b[2] - a[2]) * t,
                    ];
                    let dir = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                    (pos, dir)
                } else {
                    catmull_rom(pts, i, t)
                };
                let (dx, dy, dz) = (dir[0], dir[1], dir[2]);
                let facing = (dx * dx + dy * dy > 1e-6).then(|| dy.atan2(dx));
                let dlen = (dx * dx + dy * dy + dz * dz).sqrt();
                let pitch = if dlen > f32::EPSILON {
                    (dz / dlen).clamp(-1.0, 1.0).asin()
                } else {
                    0.0
                };
                return (pos, facing, pitch);
            }
            want -= len;
        }
        (*pts.last().unwrap(), None, 0.0)
    }

    /// The flying `(pitch, bank)` in radians (`0x7c5490`'s flying branch): pitch is the tangent's
    /// climb; bank is `2·sign(cross)·acos(t̂·d̂)` between the XY tangent and the XY direction to
    /// the point 1000 ms ahead (`0x7c5623`; 0 under the `2.384e-7` eps), snapped to ±π past ±π/2,
    /// unsmoothed. The lean direction (a left turn rolls left) is inferred: its use is untraced.
    pub(crate) fn flight_attitude(&self, now: Instant) -> (f32, f32) {
        let (pos, facing, pitch) = self.sample(now);
        let Some(f) = facing else {
            return (pitch, 0.0);
        };
        let (look, ..) = self.sample(now + Duration::from_millis(1000));
        let (dx, dy) = (look[0] - pos[0], look[1] - pos[1]);
        let dlen = (dx * dx + dy * dy).sqrt();
        if dlen <= 2.384e-7 {
            return (pitch, 0.0);
        }
        let (tx, ty) = (f.cos(), f.sin());
        let (ux, uy) = (dx / dlen, dy / dlen);
        let dot = (tx * ux + ty * uy).clamp(-1.0, 1.0);
        let cross = tx * uy - ty * ux;
        let theta = if cross < 0.0 { -dot.acos() } else { dot.acos() } * 2.0;
        let bank = if theta < -std::f32::consts::FRAC_PI_2 {
            -std::f32::consts::PI
        } else if theta >= std::f32::consts::FRAC_PI_2 {
            std::f32::consts::PI
        } else {
            theta
        };
        (pitch, bank)
    }
}

/// Uniform Catmull-Rom position and `d/du` tangent on `pts[i] → pts[i+1]` at `u ∈ [0,1]`, the
/// ends duplicated as the 1.12 client stores them (`0x601d30`, `0x601e66`), so the curve passes
/// every waypoint.
fn catmull_rom(pts: &[[f32; 3]], i: usize, u: f32) -> ([f32; 3], [f32; 3]) {
    let p0 = pts[i.saturating_sub(1)];
    let p1 = pts[i];
    let p2 = pts[i + 1];
    let p3 = pts[(i + 2).min(pts.len() - 1)];
    let (u2, u3) = (u * u, u * u * u);
    let mut pos = [0.0f32; 3];
    let mut dir = [0.0f32; 3];
    for a in 0..3 {
        // The standard uniform C-R basis: p(u) = ½·(2P₁ + (−P₀+P₂)u + (2P₀−5P₁+4P₂−P₃)u² +
        // (−P₀+3P₁−3P₂+P₃)u³); dir is its analytic d/du.
        let c1 = p2[a] - p0[a];
        let c2 = 2.0 * p0[a] - 5.0 * p1[a] + 4.0 * p2[a] - p3[a];
        let c3 = -p0[a] + 3.0 * p1[a] - 3.0 * p2[a] + p3[a];
        pos[a] = 0.5 * (2.0 * p1[a] + c1 * u + c2 * u2 + c3 * u3);
        dir[a] = 0.5 * (c1 + 2.0 * c2 * u + 3.0 * c3 * u2);
    }
    (pos, dir)
}

/// The [`Spline`] for one `SMSG_MONSTER_MOVE` along `path` (`[start, …, endpoint]`), or `None`
/// for a stop, a zero duration or a path under two points.
pub(in crate::net) fn monster_move_spline(
    path: Vec<[f32; 3]>,
    spline_id: u32,
    stop: bool,
    duration_ms: u32,
    flying: bool,
    run_mode: bool,
    final_facing: MonsterMoveFacing,
    deck: Option<u64>,
) -> Option<Spline> {
    if stop || duration_ms == 0 || path.len() < 2 {
        return None;
    }
    Some(Spline {
        points: path,
        start: Instant::now(),
        duration: Duration::from_millis(u64::from(duration_ms)),
        id: spline_id,
        // `grounded` also picks the sampler (lerp or Catmull-Rom); the clamp skips a deck path on
        // `deck`.
        grounded: !flying,
        run_mode,
        deck,
        final_facing,
    })
}

/// A monster move's stop (type 1) 3 yd or more from where its unit stands, as the path the
/// reference runs it as: the squared distance against `[0x80c5bc]` = 9.0 (`0x6019be`), then one
/// leg from the unit to the stop point (`0x601aca`-`0x601b68`) at 4× the unit's run speed
/// (`[0x80306c]` at `0x601f49`), over `len / speed · 1000` ms, rounded and at least 1
/// (`0x601f9d`-`0x601fcc`). `None` for a nearer stop, which leaves the unit where it stands
/// (`0x6019df` → `0x618750`), and for a speed of 2^-20 or less (`[0x8026bc]` at `0x601f8c`).
pub(in crate::net) fn far_stop(
    from: [f32; 3],
    to: [f32; 3],
    run: f32,
) -> Option<(Vec<[f32; 3]>, u32)> {
    let d = [0, 1, 2].map(|i| f64::from(to[i]) - f64::from(from[i]));
    let squared = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    if squared.is_nan() || squared < 9.0 {
        return None; // NaN included: `0x6019ca` reads it as near
    }
    let speed = f64::from(run) * 4.0;
    if speed.is_nan() || speed <= f64::from(2.0f32.powi(-20)) {
        return None;
    }
    // Stored as a float before the integer store (`0x601fac`-`0x601fb2`).
    let ms = ((squared.sqrt() / speed * 1000.0) as f32).round_ties_even();
    let duration = if ms <= 1.0 { 1 } else { ms as u32 };
    Some((vec![from, to], duration))
}

/// The [`Spline`] a unit is already riding in its create block, back-dated by
/// [`CreateSpline::time_passed_ms`]; `None` for a degenerate path, a zero duration, a finished
/// ride, or anything under `WOW_CREATE_SPLINE=off`.
pub(in crate::net) fn create_spline(spline: CreateSpline) -> Option<Spline> {
    if !create_spline_enabled() || ridden(&spline) {
        return None;
    }
    let passed = Duration::from_millis(u64::from(spline.time_passed_ms));
    Some(Spline {
        points: spline.path,
        // `checked_sub`: a spline older than the monotonic clock's origin would panic on `-`.
        start: Instant::now()
            .checked_sub(passed)
            .unwrap_or_else(Instant::now),
        duration: Duration::from_millis(u64::from(spline.duration_ms)),
        id: spline.id,
        grounded: !spline.flying,
        run_mode: spline.run_mode,
        // The create block's spline tail names no transport; its path is in world coordinates.
        deck: None,
        final_facing: spline.facing,
    })
}

/// A create's path with nothing left to ride: a finished ride, a zero duration or a lone point.
fn ridden(spline: &CreateSpline) -> bool {
    spline.duration_ms == 0 || spline.path.len() < 2 || spline.time_passed_ms >= spline.duration_ms
}

/// Where a create's ridden path ([`create_spline`] declines it) ends: the reference installs any
/// path the block carries (`0x619371` → `0x619387`), whose next tick finds it at its end
/// (`0x7c5490`, u = 1), stops the mover (`0x61a863`), places it at the last point from 3 yd
/// (`0x61a874` → [`snap_from_three_yards`]) and writes the end facing (`0x61a882`-`0x61a8db`).
/// The last point, and the heading the follower leaves there (its tangent, `0x7c5490`), which a
/// found final facing overrides. `None` for a path still being ridden, an empty one, and every
/// path under `WOW_CREATE_SPLINE=off`, a lever that drops the path whole.
pub(in crate::net) fn ridden_create_path(spline: &CreateSpline) -> Option<([f32; 3], Option<f32>)> {
    if !create_spline_enabled() || !ridden(spline) || spline.path.is_empty() {
        return None;
    }
    let now = Instant::now();
    let path = Spline {
        points: spline.path.clone(),
        start: now,
        duration: Duration::ZERO,
        id: spline.id,
        grounded: !spline.flying,
        run_mode: spline.run_mode,
        deck: None,
        final_facing: spline.facing,
    };
    let (end, leg, _) = path.sample(now + Duration::from_secs(1));
    Some((end, leg))
}

/// `0x616d60`: `point` replaces `at` when it lies 3 yd or more off, NaN included; a nearer one
/// leaves `at`.
pub(in crate::net) fn snap_from_three_yards(at: [f32; 3], point: [f32; 3]) -> [f32; 3] {
    let d = [0, 1, 2].map(|i| f64::from(point[i]) - f64::from(at[i]));
    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 9.0 {
        at
    } else {
        point
    }
}

/// One `csp` trace line per create block with a live spline, in either `WOW_CREATE_SPLINE` leg;
/// `left` is the yards still ahead at create time.
pub(in crate::net) fn trace_create_spline(guid: u64, spline: Option<&CreateSpline>) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    let Some(s) = spline else { return };
    let length: f32 = s
        .path
        .windows(2)
        .map(|w| {
            let (dx, dy, dz) = (w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]);
            (dx * dx + dy * dy + dz * dz).sqrt()
        })
        .sum();
    let ridden = s.time_passed_ms as f32 / s.duration_ms.max(1) as f32;
    let left = length * (1.0 - ridden).clamp(0.0, 1.0);
    benilla_assets::trace::line(
        "csp",
        &format!(
            "{guid:#x} nodes={} len={length:.2} left={left:.2} t={}/{} world{}{}{}",
            s.path.len(),
            s.time_passed_ms,
            s.duration_ms,
            if s.flying { " flying" } else { "" },
            if s.cyclic { " cyclic" } else { "" },
            if create_spline_enabled() {
                ""
            } else {
                " DROPPED(WOW_CREATE_SPLINE=off)"
            },
        ),
    );
}

/// One `mmv` trace line per `SMSG_MONSTER_MOVE`: the jump to the new path's start, `xy` the
/// desync and `z` only our terrain against the wire's.
pub(in crate::net) fn trace_move_snap(
    guid: u64,
    from: Option<[f32; 3]>,
    start: [f32; 3],
    stop: bool,
    duration_ms: u32,
) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    let snap = from.map_or("xy=? z=?".to_string(), |f| {
        let (dx, dy, dz) = (start[0] - f[0], start[1] - f[1], start[2] - f[2]);
        format!("xy={:.2} z={dz:+.2}", (dx * dx + dy * dy).sqrt())
    });
    benilla_assets::trace::line(
        "mmv",
        &format!(
            "{guid:#x} {snap} start=[{:.2},{:.2},{:.2}] dur={duration_ms}{}",
            start[0],
            start[1],
            start[2],
            if stop { " stop" } else { "" },
        ),
    );
}

/// `WOW_CREATE_SPLINE=off` drops every create-block spline, freezing a unit at first sight until
/// its next `SMSG_MONSTER_MOVE`: an A/B lever for [`create_spline`].
fn create_spline_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("WOW_CREATE_SPLINE").is_ok_and(|v| matches!(v.as_str(), "off" | "0"))
    })
}

/// Writes every path-walking entity's translation and rotation from its [`Spline`] each frame;
/// scale is left alone.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(in crate::net) fn sample_splines(
    mut commands: Commands,
    mut q: Query<(
        Entity,
        &Spline,
        &mut Transform,
        Has<CreatureSwimming>,
        // For the `spl` trace only; the sampler never gates on it.
        Option<&super::super::Guid>,
        // A deck path's destination; `transport::compose_riders` carries it to the world later.
        Option<&mut crate::transport::TransportRider>,
        // Who turns to the end's facing through the display smoother.
        Option<&NetEntity>,
        Option<&ObjectStore>,
        Has<ActiveMover>,
        // The mover state the path's end stops ([`stop_at_path_end`]).
        Option<&mut crate::net::RemoteMotion>,
    )>,
    // A `Target` facing's unit when it is not on a path itself.
    standing: Query<&Transform, Without<Spline>>,
    index: Res<GuidIndex>,
    mut trace_next: Local<f32>,
    time: Res<Time>,
) {
    let now = Instant::now();
    // The `spl` trace ticks once a second for the whole population, so its lines share an instant.
    let tracing = benilla_assets::trace::enabled_for("spl");
    let tick = tracing && time.elapsed_secs() >= *trace_next;
    if tick {
        *trace_next = time.elapsed_secs() + SPL_TRACE_SECS;
    }
    // The paths that ended facing a unit, resolved once every path has moved this frame; `true`
    // for a deck path, whose rider takes the facing.
    let mut facing_targets: Vec<(Entity, u64, [f32; 3], bool)> = Vec::new();
    for (entity, spline, mut t, swimming, guid, rider, net, store, mover, mut motion) in &mut q {
        let unit_flags = store.map_or(0, |s| s.0.unit_flags());
        let (wow_pos, facing, pitch) = spline.sample(now);
        // A deck path's sample is the rider's transport-local pose, composed later this frame.
        if let Some(deck) = spline.deck {
            // Written as a world pose it would sit near the map origin, so a missing or mismatched
            // rider freezes the unit for the frame instead.
            let done = now.saturating_duration_since(spline.start) >= spline.duration;
            if let Some(mut rider) = rider.filter(|r| r.transport_guid == deck) {
                rider.local_pos = wow_pos;
                if let Some(f) = facing {
                    rider.local_orientation = f;
                }
                // The end heads from the mover's transport-space position `+0x10` (`0x61a8d3`):
                // to a spot as sent, and to a target's world position (its `GetPosition`,
                // `0x61a8c1`), the two frames mixed as the reference mixes them.
                let end = match spline.final_facing {
                    MonsterMoveFacing::Angle(a) => Some(a),
                    MonsterMoveFacing::Spot(spot) => Some(heading_between(wow_pos, spot)),
                    MonsterMoveFacing::Target(g) => {
                        if done {
                            facing_targets.push((entity, g, wow_pos, true));
                        }
                        None
                    }
                    MonsterMoveFacing::None => None,
                };
                if let Some(f) = end.filter(|_| done) {
                    rider.local_orientation = f;
                }
            }
            if done {
                // Its world pose and facing are the deck's to compose (`compose_riders`).
                if let Some(mut rm) = motion {
                    rm.flags &= !PATH_END_STOP;
                }
                commands.entity(entity).remove::<Spline>();
            }
            continue;
        }
        // The transform as the last frame left it: a `was=` that is not last frame's sample means
        // another system writes this transform.
        let was = tick.then(|| bevy_to_wow(t.translation));
        t.translation = wow_to_bevy(wow_pos);
        if let Some(f) = facing {
            // A flying spline takes the full attitude, a swimming unit its travel pitch
            // (`0x60a110`), a walker none; roll composes innermost, about the travel axis.
            let (pitch, bank) = if !spline.grounded {
                spline.flight_attitude(now)
            } else if swimming {
                (pitch, 0.0)
            } else {
                (0.0, 0.0)
            };
            t.rotation = if pitch != 0.0 || bank != 0.0 {
                Quat::from_rotation_y(f)
                    * Quat::from_rotation_x(pitch)
                    * Quat::from_rotation_z(bank)
            } else {
                Quat::from_rotation_y(f)
            };
        }
        // The mover walks the path, its position and, from the tangent, its facing written each
        // step (`0x7c5490`), so whatever ends the path leaves it standing where the path had it.
        if let Some(rm) = motion.as_deref_mut() {
            rm.wow_pos = wow_pos;
            if let Some(f) = facing {
                rm.orientation = f;
            }
        }
        if let Some(was) = was {
            trace_ride(guid.map_or(0, |g| g.0), spline, wow_pos, was, now);
        }
        // A finished path drops its spline: `creature_anim` reads the spline's presence as moving.
        if now.saturating_duration_since(spline.start) >= spline.duration {
            // The end writes the raw facing (`0x61a820`, `0x61a882`-`0x61a8db`): an `Angle` as
            // sent, else a `Target` as the heading to that unit's position now, else a `Spot` as
            // the heading to the point (`0x47f220`), each from where the path left the unit.
            let rest = match spline.final_facing {
                MonsterMoveFacing::Target(g) => {
                    facing_targets.push((entity, g, wow_pos, false));
                    None
                }
                other => {
                    let rest = resolve_facing(other, wow_pos, |_| None);
                    if let Some(f) = rest {
                        rest_facing(
                            &mut commands,
                            entity,
                            &mut t,
                            smoothed(net.map(|n| n.kind), unit_flags, mover),
                            f,
                        );
                    }
                    rest
                }
            };
            if let Some(mut rm) = motion {
                stop_at_path_end(&mut rm, wow_pos, rest.or(facing));
            }
            if tracing {
                benilla_assets::trace::line(
                    "spl",
                    &format!("{:#x} DONE — spline dropped", guid.map_or(0, |g| g.0)),
                );
            }
            commands.entity(entity).remove::<Spline>();
        }
    }
    for (entity, guid, at, on_deck) in facing_targets {
        let target = index.0.get(&guid).and_then(|&te| {
            standing
                .get(te)
                .ok()
                .or_else(|| q.get(te).ok().map(|(_, _, t, ..)| t))
                .map(|t| bevy_to_wow(t.translation))
        });
        // An unstreamed target leaves the tangent, as `0x61a8b7` skips the write.
        let Some(f) = resolve_facing(MonsterMoveFacing::Target(guid), at, |_| target) else {
            continue;
        };
        let Ok((_, _, mut t, _, _, rider, net, store, mover, motion)) = q.get_mut(entity) else {
            continue;
        };
        if on_deck {
            if let Some(mut rider) = rider {
                rider.local_orientation = f;
            }
        } else {
            let flags = store.map_or(0, |s| s.0.unit_flags());
            let smooth = smoothed(net.map(|n| n.kind), flags, mover);
            rest_facing(&mut commands, entity, &mut t, smooth, f);
            if let Some(mut rm) = motion {
                rm.orientation = f;
            }
        }
    }
}

/// Whether a mover moves itself: a flag of `0x20ff`, which `CMovement::Update`'s substep loop
/// steps (`0x616e20`) and [`crate::net::motion::remote::reckon`] resolves; a path, when it has one,
/// drives it instead.
pub(crate) fn moves_itself(m: &crate::net::RemoteMotion) -> bool {
    m.flags & crate::creature_anim::move_flags::INTEGRATED != 0
}

/// The bits a path's end clears on its mover, `0x7c6c00`'s: forward, back and the deferred
/// forward (`0x8000`).
pub(in crate::net) const PATH_END_STOP: u32 =
    crate::creature_anim::move_flags::FORWARD | crate::creature_anim::move_flags::BACKWARD | 0x8000;

/// A world path's end on its unit's mover state: the mover stops where the path left it
/// (`0x7c6c00`), facing `facing` when the end names one, so its dead-reckoning goes on from
/// there; a later frame's clamp keeps its Z ([`ground_clamp_creatures`]).
fn stop_at_path_end(rm: &mut crate::net::RemoteMotion, at: [f32; 3], facing: Option<f32>) {
    rm.wow_pos = at;
    if let Some(f) = facing {
        rm.orientation = f;
    }
    rm.flags &= !PATH_END_STOP;
}

/// A finished path's raw facing `f`. A smoothed unit takes it as the goal its display facing
/// turns to over the next frames (`0x600cd0`), from where the path left it: the display is never
/// reset on a move (`0x601020` runs only at create and reactivate, `0x5fbaa8`, `0x5fbd81`). Its
/// ring starts empty, as no state is kept while a path drives the unit. Anything else shows it.
fn rest_facing(commands: &mut Commands, e: Entity, t: &mut Mut<Transform>, smooth: bool, f: f32) {
    if smooth {
        commands.entity(e).insert(DisplayFacing::seeded(f));
    } else {
        t.rotation = Quat::from_rotation_y(f);
    }
}

/// How often the `spl` tag samples a live ride; one second keeps a busy zone off the trace mutex.
const SPL_TRACE_SECS: f32 = 1.0;

/// One `spl` trace line per live [`Spline`] per [`SPL_TRACE_SECS`]: what is drawn, and in `was=`
/// how far the transform had moved from it coming in.
fn trace_ride(guid: u64, spline: &Spline, pos: [f32; 3], was: [f32; 3], now: Instant) {
    let elapsed = now.saturating_duration_since(spline.start).as_secs_f32();
    let (dx, dy, dz) = (pos[0] - was[0], pos[1] - was[1], pos[2] - was[2]);
    let drift = (dx * dx + dy * dy + dz * dz).sqrt();
    benilla_assets::trace::line(
        "spl",
        &format!(
            "{guid:#x} t={elapsed:.1}/{:.1} pos=[{:.2},{:.2},{:.2}] was={drift:.3} spd={:.2} nodes={} {}",
            spline.duration.as_secs_f32(),
            pos[0],
            pos[1],
            pos[2],
            spline.speed(),
            spline.points.len(),
            if spline.grounded { "ground" } else { "flying" },
        ),
    );
}

/// Whether benilla derives this body's Z and swim state, for both [`mark_swimming_creatures`] and
/// [`ground_clamp_creatures`]. The reference never asks the kind: `0x6187a0` links any unit a
/// `SMSG_MONSTER_MOVE` names (`0x619ca0`), and the per-frame vertical-zero gate
/// (`0x616cec`-`0x616d03`) reads only the mover's flags. So: every `Unit`; a `Player` a server
/// spline moves or has moved, until a relayed move takes it back (`derived_before` is
/// [`GroundClamped`]'s presence, which the relay clears); never the body we steer
/// ([`crate::net::Embodied`]); never a body whose mover moves itself, a flag of `0x20ff` and no
/// path (`self_moving`): its own step resolves its Z ([`crate::net::motion::remote::reckon`], as
/// `0x616cb0` → `0x634040`), the falling resolver `0x635b00` taking a fall's from the arc, so a
/// down-ray would flatten the arc; nothing else. A relayed player's Z comes grounded by its own
/// client.
pub(crate) fn ground_derived(
    kind: EntityKind,
    splined: bool,
    derived_before: bool,
    embodied: bool,
    self_moving: bool,
) -> bool {
    if embodied || (self_moving && !splined) {
        return false;
    }
    match kind {
        EntityKind::Unit => true,
        EntityKind::Player => splined || derived_before,
        _ => false,
    }
}

/// How far below its seat a new path's first frame settles (yd).
const PATH_SETTLE_DOWN: f32 = 4.0;
/// How far behind the foot's bevel a face still counts as met (yd): the sweep's contact test
/// compares with −1/36 (`0x632910`).
const FOOT_SLACK: f32 = 1.0 / 36.0;
/// The squared distance (yd²) from the walked pose at which a ground path's end point snaps the
/// mover onto itself: `0x616d60` compares with 9.0 (`0x80c5bc`, at `0x616d90`).
const PATH_END_SNAP_SQ: f32 = 9.0;
/// The pitch (rad) a water-walker must exceed to gather the liquid: −37° (`0x80dfe8`, `0x63161e`).
const WATER_WALK_PITCH: f32 = -0.645_771_8;
/// The most a hovering faller's sweep reaches below its feet (yd): `0x632ba0` measures the drop
/// to the floor from 1.0 (`0x632c8c`, `0x632a30`) and extends the volume down by it.
const HOVER_FALL_DROP: f32 = 1.0;
/// The height of the mover volume's foot over its apex, per yard of radius: its four bevels rise
/// 1.849399 per yard out from the feet (`0x631440`).
const FOOT_RISE: f32 = 1.849_399;
/// The mover flags that refuse a fall (`0x7c61c0` tests 0x203800 at `0x7c61d6`): swimming,
/// falling, root and fixed height.
const FALL_REFUSED: u32 = crate::creature_anim::move_flags::SWIMMING
    | crate::creature_anim::move_flags::FALLING
    | crate::creature_anim::move_flags::ROOT
    | crate::creature_anim::move_flags::FIXED_Z;
/// The most of a frame the movement tick integrates per mover (ms, `0x616642`); `0x616620`
/// skips the rest.
const TICK_WINDOW_MAX_MS: u64 = 250;

/// An idle unit's fall from where it stands, played frame by frame as the reference's movement
/// tick integrates it (`0x616620`): the arc's clock `+0x78` from rest at the seat `+0x7c`
/// (`0x7c61f0`), the drop `D(t)` in closed form (`0x7c5e70`). It ends on a floor, landing at the
/// sweep's contact (`0x635a00` → `0x7c6290`), which for a hovering unit is up to a yard above the
/// floor (`0x632ba0`); a landed idle mover is not integrated again (`0x6166f5`). It also ends when
/// the creature marker starts the unit
/// swimming, which runs on the stepped feet before the next step, as the swim decision runs after
/// the tick's integration (`0x616795` → `0x6030c0`) and its swim start lands the fall (`0x7c6e50`
/// → `0x7c6290`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct IdleFall {
    /// The arc's clock (ms): every frame's window, at most [`TICK_WINDOW_MAX_MS`] of it.
    elapsed_ms: u32,
    /// The frame clock (ms) the last step ran at.
    last_ms: u64,
}

/// What one frame of an [`IdleFall`] did.
enum FallStep {
    /// The world query under the step failed: the body hangs, its clock kept (`0x634154`).
    Hang(IdleFall),
    /// In the air at this Y.
    Falling(IdleFall, f32),
    /// The step met this floor.
    Landed(f32),
}

/// One frame of `fall` for a body at `xz` that fell from `seat_y` and stands at `prev_y`, the
/// frame clock at `now_ms`. The step's world query is the fall's swept box under the mover's
/// class word `class` (`0x633840`, the x and y of [`crate::player::edge::swept_xy`], z from the
/// step's end to the body's top), and a face crossed on the way down, or a water-walker's surface
/// (the 0x30000 liquid facets its class word gathers, `0x63162e`), lands it.
#[allow(clippy::too_many_arguments)] // the step's whole state
fn step_idle_fall(
    world: &benilla_world::collision::WorldCollision,
    fall: IdleFall,
    xz: [f32; 2],
    seat_y: f32,
    prev_y: f32,
    now_ms: u64,
    feather: bool,
    water: Option<f32>,
    hover: bool,
    class: u32,
) -> FallStep {
    // A hovering faller's volume reaches up to a yard below its feet (`0x632ba0`, under FALLING
    // and HOVER), so it lands that far above what it meets, and stays put within a yard of it.
    let reach = if hover { HOVER_FALL_DROP } else { 0.0 };
    let window = now_ms.saturating_sub(fall.last_ms).min(TICK_WINDOW_MAX_MS) as u32;
    let elapsed_ms = fall.elapsed_ms.saturating_add(window);
    let next_y = (seat_y - super::remote::fall_drop(0.0, elapsed_ms, feather)).min(prev_y);
    let feet = Vec3::new(xz[0], prev_y, xz[1]);
    let (lo, hi) = crate::player::edge::swept_xy(
        feet,
        Vec3::new(0.0, next_y - prev_y, 0.0),
        crate::player::edge::Sweep::Fall {
            drop: prev_y - next_y,
        },
    );
    let top = prev_y + crate::player::CAPSULE_HEIGHT;
    if !world.gather_ready([lo[0], lo[1], next_y - reach], [hi[0], hi[1], top], class) {
        return FallStep::Hang(IdleFall {
            last_ms: now_ms,
            ..fall
        });
    }
    let band = FOOT_RISE * crate::player::CAPSULE_RADIUS + FOOT_SLACK;
    let origin = Vec3::new(xz[0], prev_y + band, xz[1]);
    let floor = world
        .ray_body(origin, Dir3::NEG_Y, band + (prev_y - next_y) + reach)
        .map(|h| origin.y - h.distance);
    let surface = water.filter(|w| *w >= next_y - reach && *w <= prev_y);
    match floor.into_iter().chain(surface).reduce(f32::max) {
        Some(f) => FallStep::Landed((f + reach).min(prev_y)),
        None => FallStep::Falling(
            IdleFall {
                elapsed_ms,
                last_ms: now_ms,
            },
            next_y,
        ),
    }
}

/// One walker step's answer: the Y it ends at, `None` when the sweep found no floor, and whether
/// it stood on ground.
struct WalkStep {
    y: Option<f32>,
    ground: bool,
}

/// The walker's step from `from` (last frame's xz and Y) to `xz` with Δz = 0 (`0x616cb0` zeroes
/// it for a ground path) over the frame's time `dt`, through the walk resolver (`0x6367b0`, in
/// `0x634040`) on a reference body of the unit's own size, not player-driven (`0x5fa550`: step
/// height 2.0, the cos 80° limit), keeping only Y. A walk that loses its floor (it would start a
/// fall) is `y: None`.
fn walker_step(
    world: &benilla_world::collision::WorldCollision,
    (radius, height): (f32, f32),
    (pxz, py): ([f32; 2], f32),
    xz: [f32; 2],
    dt: Duration,
    hover: bool,
    water: Option<f32>,
) -> WalkStep {
    let from = bevy_to_wow(Vec3::new(pxz[0], py, pxz[1]));
    let to = bevy_to_wow(Vec3::new(xz[0], py, xz[1]));
    let mut body = benilla_collision::assemble::Body::default();
    body.st.pos = from;
    body.st.radius = radius;
    body.st.vmax_land = crate::player::TERMINAL_VELOCITY;
    body.st.vmax_swim = crate::player::FEATHER_TERMINAL_VELOCITY;
    body.height = height;
    body.floor = from[2];
    body.step_height = crate::player::CREATURE_STEP_UP_HEIGHT;
    body.player_driven = false;
    body.hover_rise = crate::player::HOVER_CLIMB_RATE;
    body.support_pt = [0.0, 0.0, 1.0];
    // A direction bit opens `0x634100`'s gate; HOVER keeps the body a yard up (`0x636e81`).
    body.st.flags = 0x1 | if hover { 0x4000_0000 } else { 0 };
    let d = [to[0] - from[0], to[1] - from[1], 0.0];
    let travel = d[0].hypot(d[1]);
    // The step's whole milliseconds, one at least: `0x634040` resolves nothing over 0 ms.
    let ms = ((dt.as_secs_f64() * 1000.0).round() as i32).max(1);
    if travel > 0.0 {
        // The speed `+0x84` the walk's fall-away lookahead flies at (`0x635f80`).
        body.st.f84 = travel / (ms as f32 * 0.001);
        body.st.f68 = d[0] / travel;
        body.st.f6c = d[1] / travel;
    }
    // A path's unit stands when a pass ends early: its heading is the spline's, not a key's.
    let r = crate::player::mover::resolve_body(&mut body, world, d, ms, water, || [0.0; 2]);
    let fell = body.st.flags & crate::creature_anim::move_flags::FALLING != 0;
    WalkStep {
        y: (!fell && !r.gated).then(|| wow_to_bevy(body.st.pos).y),
        ground: !fell && r.ground_record.is_some(),
    }
}

/// The Y a grounded mover ends its frame at (`0x634040`'s walk resolve), shared by the clamp and
/// [`crate::player::server_ride`]; a probe miss returns `seat_y`.
///
/// - `water_floor`: only under `MOVEFLAG_WATERWALKING`; the reference ORs the liquid layers into
///   one walk trace (`0x63162e`), which the `max` reproduces.
/// - `hover`: the reference ends at `z_before_snap − max(L − 1.0, 0)` (`0x636e81`-`0x636ea9`),
///   here `(y + 1.0).min(seat_y)`.
pub(crate) fn grounded_y(
    seat_y: f32,
    floor: Option<f32>,
    water_floor: Option<f32>,
    hover: bool,
) -> f32 {
    let mut y = floor.unwrap_or(seat_y);
    if let Some(w) = water_floor {
        y = y.max(w);
    }
    if hover {
        y = (y + crate::player::HOVER_HEIGHT).min(seat_y);
    }
    y
}

/// Grounds every [`ground_derived`] body on benilla's world: the 1.12 client zeroes a ground
/// spline's Δz and takes Z from the walk step's world trace, from the path's first frame on. An
/// idle unit is not integrated at all (`0x6166f5` skips a mover with no bit of 0x20ff), so it
/// stands where its pose puts it, but its create starts a fall from there, whatever is below
/// ([`IdleFall`]): `0x619320` runs `0x617b00` for a mover with no bit of 0x20ff (`0x61943c`), or,
/// for a nonzero `a3`, queues it as tag 6 (`0x617ac0`), whose replay runs `0x7c61c0`. So does
/// the end of a swim (`0x7c6e80` → `0x7c61c0`) and of a flying path (`0x7c6c00` jumps to `0x7c61c0`
/// for spline flag 0x200, vmangos's Flying). A relayed pose stands as sent: the relay's status
/// apply starts no fall (`0x618c30`). A ground path's end starts none, and keeps the walked Z
/// unless the end point stands 3 yd or more from it (`0x61a863` → `0x7c6c00`, then `0x61a874` →
/// `0x616d60`, `fcomp 9.0` at `0x616d90`). Skipped: a flying path's frames
/// and deck paths, and a swimming unit, whose wire Z is its depth (vmangos paths it in 3D without
/// the flying flag, `MoveSplineInit.cpp:191`; the reference keeps Δz under SWIMMING,
/// `[CMovement+0x40] & 0x200000` at `0x616cfa`).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(in crate::net) fn ground_clamp_creatures(
    world: benilla_world::collision::WorldCollision,
    // The liquid query: a water-walker's floor is the surface.
    points: benilla_world::world_point::WorldPoint,
    epoch: Res<benilla_world::collision::ColliderEpoch>,
    // The frame clock an idle fall steps by, as the movement tick reads its own (`0x616800`).
    time: Res<Time>,
    // A fall's landing raises the fall height `0x602d00` reads (`0x7c60c0`).
    mut landings: MessageWriter<crate::creature_anim::HardLanding>,
    mut commands: Commands,
    mut q: Query<
        (
            Entity,
            &NetEntity,
            Option<&Spline>,
            &mut Transform,
            Option<&mut GroundClamped>,
            Has<CreatureSwimming>,
            // HOVER and WATERWALKING both move the answer.
            Option<&crate::net::UnitMoveModes>,
            // [`ground_derived`]'s other Z authority, the controller.
            Has<crate::net::Embodied>,
            // The mover state a re-grounded unit's dead-reckoning goes on from.
            Option<&mut crate::net::RemoteMotion>,
            // A rider's pose is composed on its deck (`crate::transport::compose_riders`), so the
            // clamp starts it no fall.
            Has<crate::transport::TransportRider>,
            // A create or movement block posed it this frame.
            Has<FromBlock>,
            // The unit's own collision size (`[CMovement+0xb0]`/`+0xb4`), which its walk sweeps.
            Option<&crate::entities::CollisionBody>,
            Option<&CollisionHeight>,
        ),
        // A mount is a model of its unit with no movement of its own (`0x607a00`), and its
        // `Transform` is host-local: a world probe there would sink it under the rider.
        Without<crate::entities::mount::MountBody>,
    >,
) {
    let cost = clamp_cost_enabled();
    let legacy = clamp_seat_disabled();
    let now_ms = time.elapsed().as_millis() as u64;
    let t0 = cost.then(std::time::Instant::now);
    let (mut visited, mut skipped, mut held, mut cast, mut swept, mut hit_n, mut moved) =
        (0u32, 0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    // Walker-arm counters: `noflr` counts frames whose swept step found no floor (nonzero while the
    // world streams, and harmless: the frame holds the server's pose); `ratchet` counts such frames
    // left below the seat and must read 0; `deepest` and `worst` name the offender.
    let (mut noflr, mut ratchet, mut deepest) = (0u32, 0u32, f32::NEG_INFINITY);
    let mut worst: Option<(u32, [f32; 2], f32)> = None;
    // What re-armed a cast: the unit's seat moved (`reseat`) or the colliders changed under it
    // (`armed`); a nonzero steady-state `armed` means the collider set is churning.
    let (mut reseat, mut armed) = (0u32, 0u32);

    for (
        entity,
        net,
        spline,
        mut t,
        mut clamped,
        swimming,
        modes,
        embodied,
        mut motion,
        rider,
        from_block,
        size,
        height,
    ) in &mut q
    {
        let shape = (
            size.copied().unwrap_or_default().radius,
            height.map_or(crate::player::CAPSULE_HEIGHT, |h| h.0),
        );
        visited += 1;
        // The block's fall start is the status's, taken at this visit or not at all: a mover the
        // block left moving, swimming or on a path starts none (`0x61943c`).
        if from_block {
            commands.entity(entity).remove::<FromBlock>();
        }
        let self_moving = motion.as_deref().is_some_and(moves_itself);
        if !ground_derived(
            net.kind,
            spline.is_some(),
            clamped.is_some(),
            embodied,
            self_moving,
        ) {
            skipped += 1;
            continue; // somebody else owns this body's Z
        }
        if spline.is_some_and(|s| !s.grounded) {
            // A flying path is authoritative on Z; its end starts a fall (`0x7c6c00`).
            let state = GroundClamped {
                xz: [t.translation.x, t.translation.z],
                seat_y: t.translation.y,
                y_written: t.translation.y,
                hit: true,
                epoch: epoch.get(),
                modes: modes.copied().unwrap_or_default(),
                path: None,
                fall: None,
                swam: false,
                flew: true,
            };
            match clamped.as_deref_mut() {
                Some(c) => *c = state,
                None => {
                    commands.entity(entity).insert(state);
                }
            }
            skipped += 1;
            continue;
        }
        if spline.is_some_and(|s| s.deck.is_some()) {
            skipped += 1;
            continue; // a deck path: no terrain under a deck, and the wire Z is deck-local
        }
        if swimming {
            // The swim start lands a fall (`0x7c6e50` → `0x7c6290`); its end will start one.
            if let Some(c) = clamped
                .as_deref_mut()
                .filter(|c| c.fall.is_some() || !c.swam)
            {
                c.fall = None;
                c.swam = true;
            }
            skipped += 1;
            continue; // in-liquid: the wire Z is the creature's swim depth
        }
        let xz = [t.translation.x, t.translation.z];
        // The granted modes change the ray's answer, so they join the cache gate below.
        let granted = modes.copied().unwrap_or_default();
        // A Y other than the one our last clamp left was written by the unit's position owner and
        // is the new seat; with no memo, the spawn pose is the seat.
        let seat_y = match clamped.as_deref() {
            _ if legacy => t.translation.y, // `WOW_CLAMP_SEAT=off`: from our own last answer
            Some(c) if c.y_written == t.translation.y => c.seat_y,
            _ => t.translation.y,
        };
        // The unit still stands where the clamp left it: no new pose from its position owner.
        let same_pose = clamped
            .as_deref()
            .filter(|c| !legacy && c.xz == xz && c.y_written == t.translation.y);
        // The mover's one flag word `+0x40`: the relayed word and the granted modes together, as
        // the extrapolator reads it.
        let move_word = motion.as_deref().map_or(0, |m| m.flags) | granted.0;
        // The liquid joins the mover's world off the swim and pitched above −37° (`0x631610`-
        // `0x63162e`).
        let water_walking =
            granted.water_walking() && motion.as_deref().is_none_or(|m| m.pitch > WATER_WALK_PITCH);
        // A water-walker's floor is the surface, asked only where a step needs it.
        let water_at = |at: Vec3| {
            water_walking
                .then(|| {
                    let wow = bevy_to_wow(at);
                    let who = benilla_world::world_point::Subject::Unit(entity);
                    points
                        .liquid_at(who, wow)
                        .map(|l| at.y + (l.surface_z - wow[2]))
                })
                .flatten()
        };
        let hover = granted.hovering();
        if spline.is_none() {
            // What starts a fall here: a block's status (`0x619320`), a swim's end (`0x7c6e80`)
            // or a flying path's (`0x7c6c00`), each refused as `0x7c61c0` refuses it.
            let swim_ended = clamped.as_deref().is_some_and(|c| c.swam);
            let flight_ended = clamped.as_deref().is_some_and(|c| c.flew);
            let starts = from_block || swim_ended || flight_ended;
            // A ground path's end: the last step walks to the end point, and its Z stands unless
            // the end point is 3 yd or more from it, which snaps the mover there (`0x616d60`).
            let ended = clamped
                .as_deref()
                .filter(|c| !legacy && !starts && c.path.is_some())
                .map(|c| (c.xz, c.y_written));
            if let Some(from) = ended {
                let water = water_at(t.translation);
                let raw = t.translation.y;
                let walked = walker_step(&world, shape, from, xz, time.delta(), hover, water).y;
                let y = walked
                    .filter(|w| (raw - w).powi(2) < PATH_END_SNAP_SQ)
                    .unwrap_or(raw);
                if y != t.translation.y {
                    moved += 1;
                    t.translation.y = y;
                    if let Some(rm) = motion.as_deref_mut() {
                        rm.wow_pos = bevy_to_wow(t.translation);
                    }
                }
                if let Some(c) = clamped.as_deref_mut() {
                    *c = GroundClamped {
                        xz,
                        seat_y: raw,
                        y_written: y,
                        hit: true,
                        epoch: epoch.get(),
                        modes: granted,
                        path: None,
                        fall: None,
                        swam: false,
                        flew: false,
                    };
                }
                continue;
            }
            if let Some(fall) = same_pose.and_then(|c| c.fall).filter(|_| !starts) {
                let class = benilla_world::collision::WorldCollision::UNIT_MOVER_CLASS
                    | if water_walking {
                        benilla_world::collision::WorldCollision::WATER_WALK_CLASS
                    } else {
                        0
                    };
                let feather = move_word & crate::creature_anim::move_flags::SAFE_FALL != 0;
                let water = water_at(t.translation);
                let (y, fall) = match step_idle_fall(
                    &world,
                    fall,
                    xz,
                    seat_y,
                    t.translation.y,
                    now_ms,
                    feather,
                    water,
                    hover,
                    class,
                ) {
                    FallStep::Hang(f) => (t.translation.y, Some(f)),
                    FallStep::Falling(f, y) => (y, Some(f)),
                    FallStep::Landed(floor) => {
                        landings.write(crate::creature_anim::HardLanding {
                            entity,
                            descent: seat_y - floor,
                        });
                        (floor, None)
                    }
                };
                if y != t.translation.y {
                    moved += 1;
                    t.translation.y = y;
                    if let Some(rm) = motion.as_deref_mut() {
                        rm.wow_pos = bevy_to_wow(t.translation);
                    }
                }
                if let Some(c) = clamped.as_deref_mut() {
                    c.y_written = t.translation.y;
                    c.fall = fall;
                }
                continue;
            }
            if same_pose.is_some() && !starts {
                held += 1;
                continue; // not integrated: it stands
            }
            // Any other pose, the relay's among them, stands as sent.
            let starts = starts && !rider && move_word & FALL_REFUSED == 0;
            let state = GroundClamped {
                xz,
                seat_y: t.translation.y,
                y_written: t.translation.y,
                hit: true,
                epoch: epoch.get(),
                modes: granted,
                path: None,
                fall: starts.then_some(IdleFall {
                    elapsed_ms: 0,
                    last_ms: now_ms,
                }),
                swam: false,
                flew: false,
            };
            match clamped.as_deref_mut() {
                Some(c) => *c = state,
                None => {
                    commands.entity(entity).insert(state);
                }
            }
            continue;
        }
        // The cast gate: same XZ, same collider epoch, same modes, and our own answer still the Y
        // standing here, so the ray cannot answer differently. A miss never caches.
        if let Some(c) = clamped.as_deref() {
            let same_question = if legacy {
                c.y_written == t.translation.y
            } else {
                c.y_written == t.translation.y && c.epoch == epoch.get() && c.modes == granted
            };
            if c.hit && c.path == spline.map(|s| (s.id, s.start)) && c.xz == xz && same_question {
                held += 1;
                continue;
            }
            if cost && !legacy {
                if c.xz == xz && c.seat_y == seat_y {
                    armed += 1; // the world changed under a unit that didn't move
                } else {
                    reseat += 1; // the unit moved, or was moved
                }
            }
        }
        let water = water_at(t.translation);
        // A continuing walker takes the swept step from last frame's pose with Δz = 0 (step-up
        // `H` 2.0) and keeps only Y, so it rides a hill its chord cuts under. A new path settles
        // down from its seat (`0x636dcd`-`0x636e45`, `d·1.849 + 1/36`).
        let path = spline.map(|s| (s.id, s.start));
        let continuing = clamped
            .as_deref()
            .filter(|c| c.path == path)
            .map(|c| (c.xz, c.y_written));
        cast += 1;
        let (y, hit_ground) = if let Some((pxz, py)) = continuing {
            swept += 1;
            let g = walker_step(&world, shape, (pxz, py), xz, time.delta(), hover, water);
            let delta = Vec3::new(xz[0] - pxz[0], 0.0, xz[1] - pxz[1]);
            // A sweep that finds no floor holds the server's pose, as `grounded_y` does: the step's
            // no-floor drop would ratchet below a surface the one-sided cast cannot find again.
            let y = g.y.unwrap_or(seat_y);
            if benilla_assets::trace::enabled_for("clmp")
                && clamp_trace_display().is_some_and(|d| net.display_id == Some(d))
            {
                let z_of = |y: f32| bevy_to_wow(Vec3::new(0.0, y, 0.0))[2];
                benilla_assets::trace::line(
                    "clmp",
                    &format!(
                        "display={} walk from_z={:.3} seat_z={:.3} d={:.3} ground={} z={:.3}",
                        net.display_id.unwrap_or(0),
                        z_of(py),
                        z_of(seat_y),
                        delta.length(),
                        g.ground as u8,
                        z_of(y),
                    ),
                );
            }
            if g.y.is_none() {
                noflr += 1;
                if seat_y - y > 1.0e-4 {
                    ratchet += 1;
                    if seat_y - y > deepest {
                        deepest = seat_y - y;
                        worst = Some((net.display_id.unwrap_or(0), xz, y));
                    }
                }
            }
            (y, g.ground)
        } else {
            // A new path's first frame settles from its seat, at most [`PATH_SETTLE_DOWN`], and a
            // miss holds the seat. The settle sweeps the mover volume, whose foot is a pyramid
            // `1.849·r` tall on the feet (`0x631440`), a face up to 1/36 yd behind it still
            // counting (`0x632910`): a face already inside it stops the sweep at once.
            let band = FOOT_RISE * crate::player::CAPSULE_RADIUS + FOOT_SLACK;
            let origin = Vec3::new(t.translation.x, seat_y + band, t.translation.z);
            // One-sided, as the player mover grounds: a face wound away is no floor.
            let hit = world.ray_body(origin, Dir3::NEG_Y, band + PATH_SETTLE_DOWN);
            let floor = hit.as_ref().map(|h| (origin.y - h.distance).min(seat_y));
            let y = grounded_y(seat_y, floor, water, hover);
            if benilla_assets::trace::enabled_for("clmp")
                && clamp_trace_display().is_some_and(|d| net.display_id == Some(d))
            {
                let z_of = |y: f32| bevy_to_wow(Vec3::new(0.0, y, 0.0))[2];
                benilla_assets::trace::line(
                    "clmp",
                    &format!(
                        "display={} path-start seat_z={:.3} floor_z={} z={:.3}",
                        net.display_id.unwrap_or(0),
                        z_of(seat_y),
                        floor.map_or("-".to_string(), |f| format!("{:.3}", z_of(f))),
                        z_of(y),
                    ),
                );
            }
            (y, hit.is_some())
        };
        if hit_ground {
            hit_n += 1;
        }
        // Exact equality on purpose: Bevy's change detection fires on any write, and a real
        // sub-epsilon shift must still land.
        if y != t.translation.y {
            moved += 1;
            t.translation.y = y;
            // Its mover stands where the clamp put it, as the walk resolve re-derives the mover's
            // own Z (`0x6367b0`): on a path, or standing, as a derived body's mover is.
            if let Some(rm) = motion.as_deref_mut() {
                rm.wow_pos = bevy_to_wow(t.translation);
            }
        }
        let state = GroundClamped {
            xz,
            seat_y,
            y_written: t.translation.y,
            hit: hit_ground,
            epoch: epoch.get(),
            modes: granted,
            path,
            fall: None,
            swam: false,
            flew: false,
        };
        match clamped.as_deref_mut() {
            Some(c) => *c = state,
            None => {
                commands.entity(entity).insert(state);
            }
        }
    }

    if let Some(t0) = t0 {
        // `WOW_CLAMP_COST=1`: the sweep's cost per frame. `cast` against `visited` is what the
        // cast gate saves, `moved` against `hit` how often a write changes Y; quote `ms`.
        eprintln!(
            "[clamp-cost] visited={visited} skipped={skipped} held={held} cast={cast} swept={swept} reseat={reseat} armed={armed} hit={hit_n} moved={moved} noflr={noflr} ratchet={ratchet} deepest={} worst={} ms={:.3}",
            if deepest.is_finite() { format!("{deepest:+.2}") } else { "-".to_string() },
            worst.map_or_else(
                || "-".to_string(),
                |(d, xz, y)| format!("display={d}@({:.0},{:.0}) y={y:.2}", xz[0], xz[1])
            ),
            t0.elapsed().as_secs_f32() * 1000.0
        );
    }
}

/// The one display the `clmp` trace follows (`WOW_CLAMP_TRACE=<display id>`); `None` writes
/// nothing.
fn clamp_trace_display() -> Option<u32> {
    static ID: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *ID.get_or_init(|| std::env::var("WOW_CLAMP_TRACE").ok()?.trim().parse().ok())
}

/// Whether the ground-clamp meter is armed (`WOW_CLAMP_COST`). Read once, then a relaxed bool.
fn clamp_cost_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_CLAMP_COST").is_some())
}

/// `WOW_CLAMP_SEAT=off` measures from the clamp's own last answer and ignores the collider epoch:
/// the lever that reproduces a unit stuck under a late-attached floor on the same build.
fn clamp_seat_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        std::env::var("WOW_CLAMP_SEAT").is_ok_and(|v| matches!(v.as_str(), "off" | "0"))
    })
}

/// A stamped unit re-enters [`mark_swimming_creatures`] only when its `Transform` or its
/// descriptors change (a `UNIT_FIELD_FLAGS` delta must re-ask); an unstamped one every frame.
type SwimMarkGate = Or<(
    Changed<Transform>,
    Changed<ObjectStore>,
    Without<SwimEvaluated>,
)>;

type SwimMarkQuery = (
    Entity,
    &'static NetEntity,
    &'static Transform,
    Option<&'static CollisionHeight>,
    Option<&'static ObjectStore>,
    Has<CreatureSwimming>,
    Has<SwimEvaluated>,
    // [`ground_derived`]'s other inputs: the mark and the clamp must walk the same population.
    Has<Spline>,
    Has<GroundClamped>,
    Has<crate::net::Embodied>,
    Option<&'static crate::net::RemoteMotion>,
);

/// The stamp [`mark_swimming_creatures`] leaves once a unit's room claim settles; 1.12 water is
/// static, so it holds until the unit moves or the `ColliderEpoch` bumps.
#[derive(Component)]
pub(in crate::net) struct SwimEvaluated;

/// The exit band (yd) below the swim boundary: the player boundary's 1/36-yd hysteresis
/// (`0x7ff9d0`), an absolute distance, not scaled with collision height.
const CREATURE_SWIM_EXIT_BAND: f32 = 1.0 / 36.0;

/// A server-moved body ([`ground_derived`]) past the swim boundary, which no packet carries for
/// one. The 1.12 client runs its depth decision `0x6030c0` on every linked CMovement (the frame
/// walk `0x616800 → 0x615b10 → 0x616620`, the move apply `0x618c30`) and sets SWIMMING itself on
/// a unit it does not steer (`0x60df70 → 0x61a130 → 0x61a230 → 0x7c6e50`).
///
/// The decision reads `UNIT_FIELD_FLAGS` on both legs ([`crate::player::may_swim`]): a unit with
/// none of the three bits walks the lakebed, where vmangos paths it (`Object.cpp:2007`). Depth
/// uses the unit's own collision height; the point the reference measures it from is untraced.
/// The levitating bail (`0x400`) is not read: a spline-walked unit has no live flag word, and
/// vmangos sets the bit on a creature only from a script (`boss_onyxia.cpp:679`). The splash
/// (`sound::water`) sits outside the flag gate, as `0x60314a` does.
#[derive(Component)]
pub(crate) struct CreatureSwimming;

/// A body a create or movement block has just posed ([`crate::net::objects`]): the block's status
/// runs `0x619320` (`0x5ff04a`), which starts an idle mover's fall. A new unit reaches it from
/// `CGUnit_C::CGUnit_C` (`0x5fad50`, `0x5fb131` → `0x5ff070`), a re-create from `ObjectRecreate`
/// (`0x466350`, `0x466498` → `0x5ff070`) and a movement block from `0x467110` → `0x5ff030`. The
/// clamp's next visit takes it; a relayed move before then drops it.
#[derive(Component)]
pub(in crate::net) struct FromBlock;

/// The last ground clamp this unit took: its seat and the cast gate's inputs, each compared by bit.
#[derive(Component, Clone, Copy)]
pub(crate) struct GroundClamped {
    /// Where the last cast stood.
    xz: [f32; 2],
    /// The Y the answer came from: the pose the unit's position owner last wrote, never the
    /// clamp's own output.
    pub(crate) seat_y: f32,
    /// The Y standing after that cast; a different Y here is an external write, which re-seats.
    pub(crate) y_written: f32,
    /// Whether the walker's last step found a floor: only a hit caches, a miss keeps casting until
    /// the collider streams in. An idle pose casts nothing and reads `true`.
    pub(crate) hit: bool,
    /// The collider-set stamp the answer was computed against.
    epoch: u64,
    /// The granted modes the answer was computed under (HOVER and WATERWALKING change it).
    modes: crate::net::UnitMoveModes,
    /// The walker's `(spline id, start)` this continues; a new path re-seats, as the reference
    /// re-bases on every inbound movement packet (`0x7c6420`).
    path: Option<(u32, Instant)>,
    /// An idle unit's fall while it is in the air.
    fall: Option<IdleFall>,
    /// The creature marker has it swimming; the swim's end starts a fall (`0x7c6e80`).
    swam: bool,
    /// A flying path drove it; the path's end starts a fall (`0x7c6c00`).
    flew: bool,
}

impl GroundClamped {
    /// Whether the walker's swept step produced this answer rather than an idle pose.
    pub(crate) fn walking(&self) -> bool {
        self.path.is_some()
    }

    /// An idle fall's clock (ms) while it is in the air, the arc the animation driver reads.
    pub(crate) fn fall_ms(&self) -> Option<u32> {
        self.fall.map(|f| f.elapsed_ms)
    }
}

/// The reference's `0x6030c0` decision for one creature:
///
/// ```text
/// enter iff  flags ∧ depth >  0.75·h              (0x603106 test ah,0x41 + jne: ZF, strict)
/// stay  iff  flags ∧ depth >= 0.75·h − 1/36       (0x6031c5 test ah,5 + jnp: parity, inclusive)
/// ```
///
/// A false flag term forces a stop at any depth (`0x6031eb → 0x60dff0`), not only a refused start.
fn creature_swim_state(marked: bool, depth: f32, boundary: f32, unit_flags: u32) -> bool {
    if !crate::player::may_swim(unit_flags) {
        return false; // both legs: without a permit a unit can neither start nor stay
    }
    if marked {
        depth >= boundary - CREATURE_SWIM_EXIT_BAND
    } else {
        depth > boundary
    }
}

/// Maintains [`CreatureSwimming`] on every [`ground_derived`] body from the water over its feet.
/// Chained before [`ground_clamp_creatures`] so a fresh mark exempts the clamp the same frame.
/// Its marks are `try_` commands: a unit the same frame despawns (out of range, a teleport) is
/// skipped rather than warned about.
pub(in crate::net) fn mark_swimming_creatures(
    mut commands: Commands,
    // A mount swims with its unit: its host-local `Transform` is no world point (`0x607a00`).
    units: Query<SwimMarkQuery, (SwimMarkGate, Without<crate::entities::mount::MountBody>)>,
    stamped: Query<Entity, With<SwimEvaluated>>,
    world: benilla_world::world_point::WorldPoint,
    epoch: Res<benilla_world::collision::ColliderEpoch>,
    mut last_epoch: Local<Option<u64>>,
) {
    // A collider epoch change (liquid streams with the colliders) drops every stamp.
    let now = epoch.get();
    if last_epoch.replace(now) != Some(now) {
        for e in &stamped {
            commands.entity(e).try_remove::<SwimEvaluated>();
        }
    }
    for (e, net, t, collision, store, marked, evaluated, splined, clamped, embodied, motion) in
        &units
    {
        let self_moving = motion.is_some_and(moves_itself);
        if !ground_derived(net.kind, splined, clamped, embodied, self_moving) {
            continue; // GameObjects don't swim; a relayed player's flag arrives on the wire
        }
        // The unit's own room decides whose liquid answers (an interior's, not the ADT water over
        // it). An unsettled claim may not enter swim, but a stale mark may always clear.
        let who = benilla_world::world_point::Subject::Unit(e);
        if !marked && !world.room_settled(who) {
            continue; // unstamped, so retried until the claim lands
        }
        if !evaluated {
            commands.entity(e).try_insert(SwimEvaluated);
        }
        let wow = bevy_to_wow(t.translation);
        let depth = world
            .water_surface_at(who, wow)
            .map_or(f32::MIN, |s| s - wow[2]);
        let boundary = swim_enter_depth(collision.copied().unwrap_or_default().0);
        // Flags read 0 until the descriptor block lands; `Changed<ObjectStore>` re-asks then.
        let flags = store.map_or(0, |s| s.0.unit_flags());
        let swimming = creature_swim_state(marked, depth, boundary, flags);
        if swimming != marked {
            if swimming {
                commands.entity(e).try_insert(CreatureSwimming);
            } else {
                commands.entity(e).try_remove::<CreatureSwimming>();
            }
        }
    }
}

/// An idle unit's create fall: its arc, what refuses or hangs it, where it lands, and the swim it
/// may end in.
#[cfg(test)]
mod under_floor {
    use avian3d::prelude::*;
    use benilla_protocol::EntityKind;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use super::{ground_clamp_creatures, GroundClamped, Spline};
    use crate::net::NetEntity;
    use benilla_world::collision::ColliderEpoch;
    use std::time::{Duration, Instant};

    /// Auberdine's geometry: terrain, the building's floor 2.08 above it, and the server's Z for
    /// the NPCs inside 0.08 above that.
    const TERRAIN_Y: f32 = 6.98;
    const FLOOR_Y: f32 = 9.06;
    const WIRE_Y: f32 = 9.14;

    /// A 10×10 up-wound quad at `y`: a floor the one-sided down-ray stands on.
    fn floor_at(app: &mut App, y: f32) -> Entity {
        let verts = vec![
            Vec3::new(-5.0, y, -5.0),
            Vec3::new(5.0, y, -5.0),
            Vec3::new(5.0, y, 5.0),
            Vec3::new(-5.0, y, 5.0),
        ];
        app.world_mut()
            .spawn((
                RigidBody::Static,
                Collider::trimesh(verts, vec![[0u32, 2, 1], [0, 3, 2]]),
                Transform::default(),
            ))
            .id()
    }

    /// A world with the terrain in and the building's floor still building, plus one idle NPC
    /// standing at the Z the server sent for it.
    fn half_arrived_world() -> (App, Entity) {
        let mut app = App::new();
        // `WorldCollision` needs the mover's trace exclusions, which the world plugins add.
        app.init_resource::<benilla_world::collision::MoverTraceExclusions>();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>().init_resource::<ColliderEpoch>();
        app.add_message::<crate::creature_anim::HardLanding>();
        // The liquid and room facade, seeded empty: no liquid anywhere.
        benilla_world::world_point::init_world_point_resources(app.world_mut());
        // The body a walker's swept step sweeps.
        app.insert_resource(crate::player::PlayerCapsule(Collider::capsule(
            crate::player::CAPSULE_RADIUS,
            crate::player::CAPSULE_HEIGHT - 2.0 * crate::player::CAPSULE_RADIUS,
        )));
        // `update()` never runs plugin `finish()`, where avian adds its diagnostics resources.
        app.finish();
        app.cleanup();
        floor_at(&mut app, TERRAIN_Y);
        let npc = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_xyz(0.0, WIRE_Y, 0.0),
                super::FromBlock,
            ))
            .id();
        app.update(); // seats Position/Rotation and the collider trees
        (app, npc)
    }

    fn clamp(app: &mut App) {
        app.world_mut()
            .run_system_once(ground_clamp_creatures)
            .expect("run the clamp");
    }

    fn y_of(app: &App, e: Entity) -> f32 {
        app.world().get::<Transform>(e).unwrap().translation.y
    }

    /// `n` frames of `ms` each: the frame clock moves on, the creature marker runs on the last
    /// frame's pose, then the clamp, as in the schedule.
    fn frames(app: &mut App, n: usize, ms: u64) {
        for _ in 0..n {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(ms));
            app.world_mut()
                .run_system_once(super::mark_swimming_creatures)
                .expect("run the marker");
            clamp(app);
        }
    }

    fn set_y(app: &mut App, e: Entity, y: f32) {
        app.world_mut()
            .get_mut::<Transform>(e)
            .unwrap()
            .translation
            .y = y;
    }

    fn drop_at(ms: u32) -> f32 {
        super::super::remote::fall_drop(0.0, ms, false)
    }

    /// The building whose floor is [`FLOOR_Y`], as a map object's box (WoW XY (−5, −5)..(5, 5)).
    const BUILDING: [[f32; 3]; 2] = [[-5.0, -5.0, TERRAIN_Y], [5.0, 5.0, FLOOR_Y + 3.0]];

    fn building_loaded(app: &mut App, loaded: bool) {
        let unready = if loaded { vec![] } else { vec![BUILDING] };
        app.insert_resource(
            benilla_world::terrain_stream::TerrainResidency::with_unready_map_objects(unready),
        );
    }

    /// A unit created inside a building that has not loaded hangs at the server's pose, its fall's
    /// world query failing (`0x6aaab0`), and lands on the floor once the building is in, not on the
    /// terrain under it.
    #[test]
    fn a_unit_created_in_an_unloaded_building_lands_on_its_floor() {
        let (mut app, npc) = half_arrived_world();
        building_loaded(&mut app, false);
        clamp(&mut app);
        frames(&mut app, 30, 16);
        assert_eq!(y_of(&app, npc), WIRE_Y, "it hangs while the building loads");
        assert_eq!(
            app.world().get::<GroundClamped>(npc).unwrap().seat_y,
            WIRE_Y,
            "the seat is the server's Z"
        );
        floor_at(&mut app, FLOOR_Y);
        app.update();
        building_loaded(&mut app, true);
        frames(&mut app, 30, 16);
        assert_eq!(y_of(&app, npc), FLOOR_Y, "it lands on the building's floor");
    }

    /// A unit the server seats above its floor falls onto it by the arc, however little the
    /// drop: `0x619320` starts the fall for every idle create, with no floor test (`0x61943c`).
    /// The landing raises the fall height (`0x7c60c0`).
    #[test]
    fn a_unit_seated_high_above_its_floor_falls_onto_it() {
        let (mut app, npc) = half_arrived_world();
        let high = TERRAIN_Y + 5.8;
        set_y(&mut app, npc, high);
        clamp(&mut app);
        assert_eq!(y_of(&app, npc), high, "the fall starts from the seat");
        frames(&mut app, 25, 16);
        let mid = y_of(&app, npc);
        assert!(
            (mid - (high - drop_at(400))).abs() < 1.0e-4,
            "0.4 s in, the arc stands {} under the seat: {mid}",
            drop_at(400)
        );
        frames(&mut app, 30, 16);
        assert!(
            (y_of(&app, npc) - TERRAIN_Y).abs() < 1.0e-3,
            "it lands: {}",
            y_of(&app, npc)
        );
        assert!(app
            .world()
            .get::<GroundClamped>(npc)
            .unwrap()
            .fall
            .is_none());
        let landings = app
            .world()
            .resource::<bevy::ecs::message::Messages<crate::creature_anim::HardLanding>>();
        assert!(
            landings
                .iter_current_update_messages()
                .any(|l| l.entity == npc && (l.descent - 5.8).abs() < 1.0e-3),
            "the landing carries the 5.8 yd fall height"
        );

        // A few hundredths up falls too, by the arc.
        let (mut app, npc) = half_arrived_world();
        set_y(&mut app, npc, TERRAIN_Y + 0.03);
        clamp(&mut app);
        frames(&mut app, 1, 16);
        let y = y_of(&app, npc);
        assert!(
            y < TERRAIN_Y + 0.03 && y > TERRAIN_Y,
            "16 ms in it is on its way down, not snapped: {y}"
        );
        frames(&mut app, 10, 16);
        assert_eq!(y_of(&app, npc), TERRAIN_Y, "and lands");
    }

    /// A failed world query hangs the body with its fall clock kept (`0x634154`): the arc goes on
    /// from where it hung, not from where the frame clock has got to.
    #[test]
    fn a_hang_keeps_the_fall_clock() {
        let (mut app, npc) = half_arrived_world();
        let high = TERRAIN_Y + 40.0;
        set_y(&mut app, npc, high);
        clamp(&mut app);
        frames(&mut app, 10, 16); // 160 ms of arc
        let at = y_of(&app, npc);
        assert!((at - (high - drop_at(160))).abs() < 1.0e-4);
        // A building over the whole column: every step hangs.
        app.insert_resource(
            benilla_world::terrain_stream::TerrainResidency::with_unready_map_objects([[
                [-5.0, -5.0, -100.0],
                [5.0, 5.0, 100.0],
            ]]),
        );
        frames(&mut app, 30, 16);
        assert_eq!(y_of(&app, npc), at, "it hangs");
        building_loaded(&mut app, true);
        frames(&mut app, 1, 16);
        let next = y_of(&app, npc);
        assert!(
            (next - (high - drop_at(176))).abs() < 1.0e-4,
            "one step on from 160 ms, not 656: {next}"
        );
    }

    /// The tick integrates at most 250 ms of a frame (`0x616642`): a long frame's step is 250 ms.
    #[test]
    fn a_long_frame_steps_the_fall_250_ms() {
        let (mut app, npc) = half_arrived_world();
        let high = TERRAIN_Y + 40.0;
        set_y(&mut app, npc, high);
        clamp(&mut app);
        frames(&mut app, 1, 1000);
        assert!(
            (y_of(&app, npc) - (high - drop_at(250))).abs() < 1.0e-4,
            "{}",
            y_of(&app, npc)
        );
    }

    /// A ground-clamped unit standing at `high`, with a mover whose flags are `flags`.
    fn mover_at(app: &mut App, high: f32, flags: u32) -> Entity {
        app.world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_xyz(1.0, high, 1.0),
                super::FromBlock,
                crate::net::RemoteMotion {
                    wow_pos: [0.0, 0.0, 0.0],
                    orientation: 0.0,
                    flags,
                    pitch: 0.0,
                    speed: 0.0,
                    vertical_velocity: 0.0,
                    jump_xy_vel: [0.0; 2],
                    fall_start: None,
                    pending: std::collections::VecDeque::new(),
                    relay: Default::default(),
                    last_apply_ms: 0.0,
                    last_apply_pos: [0.0; 3],
                    fired_at_ms: None,
                },
            ))
            .id()
    }

    /// `0x7c61c0` refuses a fall to a mover whose word `+0x40` has a bit of 0x203800: root (by the
    /// wire or by a granted mode), fixed height and swimming, the wire's SWIMMING on a unit the
    /// marker has not marked (falling never reaches the idle arm). Levitation is no refusal. The
    /// clamp starts a rider, whose pose its deck composes, no fall.
    #[test]
    fn a_refused_or_riding_unit_keeps_its_seat_high_above_its_floor() {
        use crate::creature_anim::move_flags::{FIXED_Z, LEVITATING, ROOT, SWIMMING};
        let (mut app, _) = half_arrived_world();
        let high = TERRAIN_Y + 5.8;
        let rooted = mover_at(&mut app, high, ROOT);
        let granted_root = mover_at(&mut app, high, 0);
        app.world_mut()
            .entity_mut(granted_root)
            .insert(crate::net::UnitMoveModes(ROOT));
        let fixed = mover_at(&mut app, high, FIXED_Z);
        let swimming = mover_at(&mut app, high, SWIMMING);
        let rider = mover_at(&mut app, high, 0);
        app.world_mut()
            .entity_mut(rider)
            .insert(crate::transport::TransportRider {
                transport_guid: 9,
                local_pos: [0.0; 3],
                local_orientation: 0.0,
            });
        let levitating = mover_at(&mut app, high, LEVITATING);
        app.update();
        clamp(&mut app);
        frames(&mut app, 60, 16);
        for (e, what) in [
            (rooted, "a rooted mover"),
            (granted_root, "a mover rooted by a granted mode"),
            (fixed, "a fixed-height mover"),
            (swimming, "a swimming mover"),
            (rider, "a rider"),
        ] {
            assert_eq!(y_of(&app, e), high, "{what} never starts a fall");
        }
        assert!(
            (y_of(&app, levitating) - TERRAIN_Y).abs() < 1.0e-3,
            "levitation does not refuse a fall: {}",
            y_of(&app, levitating)
        );
    }

    /// A landed idle unit is not integrated again (`0x6166f5`): a collider batch, or a building
    /// loading over it, moves nothing.
    #[test]
    fn a_landed_unit_stands() {
        let (mut app, _) = half_arrived_world();
        let high = TERRAIN_Y + 5.8;
        let npc = mover_at(&mut app, high, 0);
        app.update();
        clamp(&mut app);
        frames(&mut app, 60, 16);
        let landed = y_of(&app, npc);
        assert!((landed - TERRAIN_Y).abs() < 1.0e-3, "it lands: {landed}");

        building_loaded(&mut app, false);
        app.world_mut().resource_mut::<ColliderEpoch>().bump();
        frames(&mut app, 3, 16);
        assert_eq!(y_of(&app, npc), landed, "it stands");
    }

    /// A pose the relay set stands as sent, wherever it is (`0x618c30` starts no fall); the relay
    /// takes the clamp's memo, as `unit_move` does. A movement block's pose falls again
    /// (`0x5ff030` → `0x619320`).
    #[test]
    fn a_relayed_pose_stands_and_a_blocks_falls() {
        let (mut app, _) = half_arrived_world();
        let high = TERRAIN_Y + 5.8;
        let npc = mover_at(&mut app, high, 0);
        app.update();
        clamp(&mut app);
        frames(&mut app, 60, 16);
        assert!(
            (y_of(&app, npc) - TERRAIN_Y).abs() < 1.0e-3,
            "its create falls"
        );
        app.world_mut().entity_mut(npc).remove::<GroundClamped>();
        set_y(&mut app, npc, high);
        frames(&mut app, 30, 16);
        assert_eq!(y_of(&app, npc), high, "the relay's pose stands");
        app.world_mut().entity_mut(npc).insert(super::FromBlock);
        set_y(&mut app, npc, high + 1.0);
        frames(&mut app, 60, 16);
        assert!(
            (y_of(&app, npc) - TERRAIN_Y).abs() < 1.0e-3,
            "the block's falls"
        );
    }

    /// A flying path's end starts a fall from where it ends (`0x7c6c00` → `0x7c61c0` for spline
    /// flag 0x200).
    #[test]
    fn a_flying_paths_end_falls() {
        let (mut app, npc) = half_arrived_world();
        clamp(&mut app);
        frames(&mut app, 40, 16);
        assert_eq!(y_of(&app, npc), TERRAIN_Y, "its create lands");
        let high = TERRAIN_Y + 5.0;
        app.world_mut().entity_mut(npc).insert(Spline {
            deck: None,
            final_facing: benilla_protocol::MonsterMoveFacing::None,
            points: vec![[0.0, 0.0, high], [0.0, 0.0, high]],
            start: Instant::now(),
            duration: Duration::from_secs(1),
            id: 3,
            grounded: false,
            run_mode: true,
        });
        set_y(&mut app, npc, high);
        frames(&mut app, 5, 16);
        assert_eq!(y_of(&app, npc), high, "the flight owns its Z");
        app.world_mut().entity_mut(npc).remove::<Spline>();
        frames(&mut app, 60, 16);
        assert!(
            (y_of(&app, npc) - TERRAIN_Y).abs() < 1.0e-3,
            "its end falls"
        );
    }

    /// A hovering unit's fall sweeps a volume reaching up to a yard below its feet (`0x632ba0`
    /// under FALLING and HOVER, `0x632a30`), so it lands a yard above the floor, and one seated
    /// within a yard of it stays put.
    #[test]
    fn a_hovering_units_fall_lands_a_yard_above_its_floor() {
        let hover = |app: &mut App, e: Entity| {
            app.world_mut()
                .entity_mut(e)
                .insert(crate::net::UnitMoveModes(
                    crate::creature_anim::move_flags::HOVER,
                ));
        };
        let (mut app, npc) = half_arrived_world();
        hover(&mut app, npc);
        clamp(&mut app);
        frames(&mut app, 40, 16);
        let y = y_of(&app, npc);
        assert!((y - (TERRAIN_Y + 1.0)).abs() < 1.0e-3, "a yard up: {y}");

        let (mut app, npc) = half_arrived_world();
        hover(&mut app, npc);
        set_y(&mut app, npc, TERRAIN_Y + 0.6);
        clamp(&mut app);
        frames(&mut app, 20, 16);
        assert_eq!(y_of(&app, npc), TERRAIN_Y + 0.6, "within a yard: it stays");
    }

    /// A fall into water stops where the marker starts the unit swimming, on the first frame's
    /// step past `0.75·h` (`0x616795` → `0x6030c0`, strict at `0x603106`), whatever its hover; a
    /// unit that may not swim falls through to the bed. When the swim ends, the unit falls on from
    /// where it swam (`0x7c6e80` → `0x7c61c0`), never back up to its seat.
    #[test]
    fn a_fall_into_water_stops_where_the_unit_starts_swimming() {
        use benilla_world::liquid::{LiquidSource, WaterChunkInfo};
        let (mut app, _) = half_arrived_world();
        let surface = TERRAIN_Y + 3.0;
        // Still water over the WoW XY square (−5, −5)..(5, 5).
        app.world_mut().spawn(WaterChunkInfo::new(
            LiquidSource::AdtChunk,
            benilla_formats::LiquidKind::Still,
            [2, 2],
            vec![
                [-5.0, -5.0, surface],
                [5.0, -5.0, surface],
                [-5.0, 5.0, surface],
                [5.0, 5.0, surface],
            ],
            vec![true],
        ));
        benilla_world::world_point::index_spawned_liquids(app.world_mut());
        let seat = surface + 4.09;
        let h = 2.0; // the swim boundary 1.5 under the surface
        let store = |unit_flags: u32| {
            crate::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                46, // UNIT_FIELD_FLAGS
                unit_flags,
            )]))
        };
        let unit = |app: &mut App, unit_flags: u32, hover: bool| {
            let e = mover_at(app, seat, 0);
            let mut e = app.world_mut().entity_mut(e);
            e.insert((
                crate::entities::CollisionHeight(h),
                store(unit_flags),
                benilla_world::wmo_portal::UnitWmoRoom::default(), // outdoors
            ));
            if hover {
                e.insert(crate::net::UnitMoveModes(
                    crate::creature_anim::move_flags::HOVER,
                ));
            }
            e.id()
        };
        let swimmer = unit(&mut app, 0x8000, false);
        let hovering = unit(&mut app, 0x8000, true);
        let walker = unit(&mut app, 0, false);
        app.update();
        clamp(&mut app);
        frames(&mut app, 120, 16);
        let boundary = 0.75 * h;
        for (e, what) in [(swimmer, "a swimmer"), (hovering, "a hovering swimmer")] {
            assert!(
                app.world().get::<super::CreatureSwimming>(e).is_some(),
                "{what} swims"
            );
            let depth = surface - y_of(&app, e);
            // At about 15 yd/s a 16 ms step is about 0.24 yd.
            assert!(
                depth > boundary && depth < boundary + 0.3,
                "{what} stops one step past the boundary: {depth}"
            );
        }
        assert_eq!(
            y_of(&app, swimmer),
            y_of(&app, hovering),
            "no hover lift in water"
        );
        assert!(
            (y_of(&app, walker) - TERRAIN_Y).abs() < 1.0e-3,
            "a unit that may not swim falls to the bed: {}",
            y_of(&app, walker)
        );

        // The swim permit goes: the mark clears and the unit falls on to the bed.
        let swam_at = y_of(&app, swimmer);
        app.world_mut().entity_mut(swimmer).insert(store(0));
        for _ in 0..60 {
            frames(&mut app, 1, 16);
            assert!(y_of(&app, swimmer) <= swam_at, "never back up to the seat");
        }
        assert!(
            (y_of(&app, swimmer) - TERRAIN_Y).abs() < 1.0e-3,
            "it lands on the bed: {}",
            y_of(&app, swimmer)
        );
    }

    /// A unit seated just under a floor stays at its seat: the face lies inside the volume's foot,
    /// so its fall's first step meets it at once and it neither climbs onto the floor nor falls
    /// through it.
    #[test]
    fn a_unit_seated_just_under_a_floor_stays_at_its_seat() {
        // The foot `1.849·r` tall plus the 1/36 yd behind its bevel (`0x632910`): 0.644 yd.
        for under in [0.05, 0.63] {
            let (mut app, npc) = half_arrived_world();
            let deck = TERRAIN_Y + 10.0;
            floor_at(&mut app, deck);
            let seat = deck - under;
            set_y(&mut app, npc, seat);
            app.update();
            clamp(&mut app);
            frames(&mut app, 30, 16);
            assert_eq!(
                y_of(&app, npc),
                seat,
                "{under} yd under: the deck is inside the foot, no climb and no fall through"
            );
        }
    }

    /// A water-walker's fall lands on the surface only pitched above −37° (`0x63161e`): pitched
    /// further down, the liquid is not in its world and it falls to the bed.
    #[test]
    fn a_water_walker_pitched_steeply_down_falls_through_the_surface() {
        use benilla_world::liquid::{LiquidSource, WaterChunkInfo};
        let (mut app, _) = half_arrived_world();
        let surface = TERRAIN_Y + 3.0;
        app.world_mut().spawn(WaterChunkInfo::new(
            LiquidSource::AdtChunk,
            benilla_formats::LiquidKind::Still,
            [2, 2],
            vec![
                [-5.0, -5.0, surface],
                [5.0, -5.0, surface],
                [-5.0, 5.0, surface],
                [5.0, 5.0, surface],
            ],
            vec![true],
        ));
        benilla_world::world_point::index_spawned_liquids(app.world_mut());
        let walker = |app: &mut App, pitch: f32| {
            let e = mover_at(app, surface + 4.0, 0);
            app.world_mut()
                .get_mut::<crate::net::RemoteMotion>(e)
                .unwrap()
                .pitch = pitch;
            app.world_mut()
                .entity_mut(e)
                .insert(crate::net::UnitMoveModes(
                    crate::creature_anim::move_flags::WATER_WALKING,
                ));
            e
        };
        let level = walker(&mut app, 0.0);
        let down = walker(&mut app, -0.7);
        app.update();
        clamp(&mut app);
        frames(&mut app, 60, 16);
        assert!(
            (y_of(&app, level) - surface).abs() < 1.0e-3,
            "on the surface"
        );
        assert!((y_of(&app, down) - TERRAIN_Y).abs() < 1.0e-3, "on the bed");
    }

    /// A mount child is a model of its unit (`0x607a00`) with a host-local `Transform`: the clamp
    /// grounds the mounted unit and never probes the child's local origin as a world point, where
    /// a floor just under it would sink the mount by its host's height.
    #[test]
    fn a_mount_child_is_never_grounded_by_its_local_origin() {
        let (mut app, npc) = half_arrived_world();
        // A floor under the child's local origin read as a world point, in the probe's reach.
        floor_at(&mut app, -1.0);
        app.update();
        let mount = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: Some(1),
                    scale: 1.0,
                },
                crate::entities::mount::MountBody { host: npc },
                Transform::default(),
                ChildOf(npc),
            ))
            .id();
        clamp(&mut app);
        frames(&mut app, 40, 16);
        assert_eq!(y_of(&app, npc), TERRAIN_Y, "the mounted unit is grounded");
        assert_eq!(
            y_of(&app, mount),
            0.0,
            "the mount stays at its unit's origin, not dropped onto a floor near (0, 0)"
        );
        assert!(app.world().get::<GroundClamped>(mount).is_none());
    }

    /// With no liquid, water walking changes nothing: the fall lands on the terrain.
    #[test]
    fn water_walking_with_no_liquid_changes_nothing() {
        let (mut app, npc) = half_arrived_world();
        app.world_mut()
            .entity_mut(npc)
            .insert(crate::net::UnitMoveModes(
                crate::creature_anim::move_flags::WATER_WALKING,
            ));
        clamp(&mut app);
        frames(&mut app, 40, 16);
        assert_eq!(
            y_of(&app, npc),
            TERRAIN_Y,
            "no liquid over this NPC: the terrain is still the only floor"
        );
    }

    #[test]
    fn a_settled_unit_is_not_re_cast_while_the_world_holds_still() {
        // A landed idle unit is held: its memo is untouched.
        let (mut app, npc) = half_arrived_world();
        clamp(&mut app);
        frames(&mut app, 40, 16);
        let before = *app.world().get::<GroundClamped>(npc).unwrap();
        frames(&mut app, 2, 16);
        let after = *app.world().get::<GroundClamped>(npc).unwrap();
        assert_eq!(
            (before.seat_y, before.y_written, before.epoch),
            (after.seat_y, after.y_written, after.epoch),
            "a held unit's memo is untouched — nothing re-asked the ground"
        );
    }

    /// With nothing below, the fall goes on: no floor ever puts the unit back at its seat.
    #[test]
    fn a_unit_with_no_ground_below_falls_on() {
        let (mut app, npc) = half_arrived_world();
        let seat = TERRAIN_Y + 40.0;
        set_y(&mut app, npc, seat);
        // Out of the terrain's XY square: nothing below.
        app.world_mut()
            .get_mut::<Transform>(npc)
            .unwrap()
            .translation
            .x = 50.0;
        clamp(&mut app);
        frames(&mut app, 10, 16);
        let y = y_of(&app, npc);
        assert!(y < seat, "it falls: {y}");
        frames(&mut app, 10, 16);
        assert!(y_of(&app, npc) < y, "and keeps falling");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spline `frac` of the way through its ride: 10 s duration, started `frac·10 s` ago.
    fn spline_at(points: Vec<[f32; 3]>, grounded: bool, frac: f32) -> (Spline, Instant) {
        let spline = Spline {
            deck: None,
            final_facing: benilla_protocol::MonsterMoveFacing::None,
            points,
            start: Instant::now() - Duration::from_secs_f32(10.0 * frac),
            duration: Duration::from_secs(10),
            id: 7,
            grounded,
            run_mode: true,
        };
        let now = Instant::now();
        (spline, now)
    }

    /// A ground path is a straight lerp: mid first leg of an L it sits on the chord, facing along.
    #[test]
    fn ground_path_samples_linearly() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let (s, now) = spline_at(pts, true, 0.25); // half of segment 0 (20 yd total)
        let (pos, facing, pitch) = s.sample(now);
        assert!(
            (pos[0] - 5.0).abs() < 0.05 && pos[1].abs() < 1e-3,
            "{pos:?}"
        );
        assert!(facing.unwrap().abs() < 1e-3);
        assert_eq!(pitch, 0.0);
    }

    /// A flying path passes through every waypoint: at the chord-length boundary it is the corner.
    #[test]
    fn flying_path_passes_through_waypoints() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let (s, now) = spline_at(pts, false, 0.5); // exactly the corner (10 of 20 yd)
        let (pos, _, _) = s.sample(now);
        assert!(
            (pos[0] - 10.0).abs() < 0.05 && pos[1].abs() < 0.05,
            "corner waypoint expected, got {pos:?}"
        );
    }

    /// A flying path curves off the straight chord mid-segment, where a ground path stays on it.
    #[test]
    fn flying_path_bends_off_the_chord() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let (s, now) = spline_at(pts, false, 0.25);
        let (pos, _, _) = s.sample(now);
        assert!(
            pos[1].abs() > 0.1,
            "expected a curved deviation off the y=0 chord, got {pos:?}"
        );
    }

    /// A straight climb pitches by the tangent (45° here) and never banks: θ = 2·acos(1) = 0.
    #[test]
    fn a_straight_climb_pitches_by_the_tangent_and_never_banks() {
        let pts = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 10.0]];
        let (s, now) = spline_at(pts, false, 0.3);
        let (pitch, bank) = s.flight_attitude(now);
        assert!(
            (pitch - std::f32::consts::FRAC_PI_4).abs() < 0.05,
            "45° climb tangent, got pitch {pitch}"
        );
        assert_eq!(bank, 0.0, "no bank on a straight path");
    }

    /// A left turn (`cross > 0`) banks positive, a right turn negative, both inside the snap.
    #[test]
    fn a_turn_banks_into_itself() {
        let left = vec![[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [30.0, 30.0, 0.0]];
        let (s, now) = spline_at(left, false, 0.42);
        let (_, bank) = s.flight_attitude(now);
        assert!(
            bank > 0.1 && bank < std::f32::consts::FRAC_PI_2,
            "left turn leans left, unsnapped — got {bank}"
        );
        let right = vec![[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [30.0, -30.0, 0.0]];
        let (s, now) = spline_at(right, false, 0.42);
        let (_, bank) = s.flight_attitude(now);
        assert!(
            bank < -0.1 && bank > -std::f32::consts::FRAC_PI_2,
            "right turn leans right, unsnapped — got {bank}"
        );
    }

    /// A create-block spline joins the walk in progress: 9 s into a 12 s, 20-yd path is 15 yd in.
    #[test]
    fn a_create_spline_joins_the_walk_in_progress() {
        let s = create_spline(CreateSpline {
            path: vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0]],
            id: 7,
            time_passed_ms: 9_000,
            duration_ms: 12_000,
            flying: false,
            cyclic: false,
            run_mode: true,
            facing: MonsterMoveFacing::None,
        })
        .expect("a live walk");
        let (pos, facing, _) = s.sample(Instant::now());
        assert!(
            (pos[0] - 15.0).abs() < 0.05 && pos[1].abs() < 1e-3,
            "expected three quarters along, got {pos:?}"
        );
        assert!(facing.unwrap().abs() < 1e-3, "facing down the path");
        assert!(s.grounded, "no Flying bit ⇒ terrain-clamped");
    }

    /// A finished or degenerate create-block ride is no walk.
    #[test]
    fn a_finished_or_degenerate_create_spline_is_no_walk() {
        let spline = |time_passed_ms, duration_ms, path: Vec<[f32; 3]>| CreateSpline {
            path,
            id: 1,
            time_passed_ms,
            duration_ms,
            flying: false,
            cyclic: false,
            run_mode: true,
            facing: MonsterMoveFacing::None,
        };
        let straight = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
        assert!(create_spline(spline(5_000, 5_000, straight.clone())).is_none());
        assert!(create_spline(spline(0, 0, straight)).is_none());
        assert!(create_spline(spline(0, 5_000, vec![[1.0, 2.0, 3.0]])).is_none());
    }

    /// A ridden create path ends at its last point, heading down its last leg (`0x7c5490`), and
    /// the end places a unit there only from 3 yd (`0x616d60`).
    #[test]
    fn a_ridden_create_path_ends_at_its_last_point_from_three_yards() {
        let ridden = CreateSpline {
            path: vec![[10.0, -10.0, 0.0], [10.0, 10.0, 0.0]],
            id: 1,
            time_passed_ms: 5_000,
            duration_ms: 5_000,
            flying: false,
            cyclic: false,
            run_mode: true,
            facing: MonsterMoveFacing::None,
        };
        let (end, leg) = super::ridden_create_path(&ridden).expect("ridden");
        assert_eq!(end, [10.0, 10.0, 0.0]);
        let leg = leg.expect("a leg");
        assert!((leg - std::f32::consts::FRAC_PI_2).abs() < 1e-5, "{leg}");
        let riding = CreateSpline {
            time_passed_ms: 1_000,
            ..ridden
        };
        assert!(super::ridden_create_path(&riding).is_none(), "still riding");
        let snap = super::snap_from_three_yards;
        assert_eq!(
            snap([0.0; 3], [3.0, 0.0, 0.0]),
            [3.0, 0.0, 0.0],
            "3 yd moves"
        );
        assert_eq!(snap([0.0; 3], [2.9, 0.0, 0.0]), [0.0; 3], "nearer stays");
        assert!(
            snap([0.0; 3], [f32::NAN, 0.0, 0.0])[0].is_nan(),
            "NaN moves"
        );
    }

    /// Near a hairpin the doubled angle passes π/2 and the bank snaps to a full ±π roll.
    #[test]
    fn a_hairpin_snaps_the_bank_to_a_full_roll() {
        let pts = vec![[0.0, 0.0, 0.0], [80.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
        let (s, now) = spline_at(pts, false, 0.47);
        let (_, bank) = s.flight_attitude(now);
        assert_eq!(
            bank.abs(),
            std::f32::consts::PI,
            "the antipodal guard writes the ±π constant, got {bank}"
        );
    }
}

/// [`creature_swim_state`] at a sea giant's numbers: with no swim flag it wades at any depth
/// (without `CREATURE_STATIC_FLAG_CAN_SWIM` vmangos clears `UNIT_FLAG_USE_SWIM_ANIMATION`,
/// `Creature.cpp:517`); with any one of the three gate bits it swims.
#[cfg(test)]
mod swim_gate {
    use super::{creature_swim_state, CREATURE_SWIM_EXIT_BAND};
    use crate::player::swim_enter_depth;

    /// The Shore Strider from the DBCs: display 4945 → CreatureModelData 35 (`SeaGiant.mdx`),
    /// `collisionHeight` 2.083, `CreatureDisplayInfo.scale` 1.75, `modelScale` 1.0.
    const SEA_GIANT_H: f32 = 2.083 * 1.75;

    const NO_FLAGS: u32 = 0;
    const USE_SWIM_ANIMATION: u32 = 0x8000;
    const PLAYER_CONTROLLED: u32 = 0x8;
    const PET_IN_COMBAT: u32 = 0x800;

    #[test]
    fn a_sea_giant_walks_the_lakebed_however_deep_the_water() {
        let boundary = swim_enter_depth(SEA_GIANT_H);
        // Just past the boundary, then far past it.
        for depth in [boundary + 0.01, boundary * 2.0, 100.0] {
            assert!(
                !creature_swim_state(false, depth, boundary, NO_FLAGS),
                "a unit with no swim flag must never enter swim (depth {depth})"
            );
        }
    }

    /// Any one of the three bits admits the unit on the same depth law.
    #[test]
    fn a_flagged_unit_still_enters_on_the_same_depth_law() {
        let boundary = swim_enter_depth(SEA_GIANT_H);
        for flags in [
            USE_SWIM_ANIMATION,
            PLAYER_CONTROLLED,
            PET_IN_COMBAT,
            USE_SWIM_ANIMATION | PLAYER_CONTROLLED | PET_IN_COMBAT,
        ] {
            assert!(
                creature_swim_state(false, boundary + 0.01, boundary, flags),
                "flags {flags:#x} deep enough → swims"
            );
            assert!(
                !creature_swim_state(false, boundary, boundary, flags),
                "flags {flags:#x} exactly at the boundary → not yet (the compare is STRICT)"
            );
        }
    }

    /// Leaving keeps the 1/36-yd band and is inclusive at its edge (`0x6031c5`, a parity test),
    /// where entering is strict (`0x603106`, a ZF test).
    #[test]
    fn leaving_keeps_its_hysteresis_and_is_inclusive_where_entering_is_strict() {
        let boundary = swim_enter_depth(SEA_GIANT_H);
        let flags = USE_SWIM_ANIMATION;
        assert!(
            creature_swim_state(true, boundary - CREATURE_SWIM_EXIT_BAND, boundary, flags),
            "exactly at the lower edge it holds (the stay compare is inclusive)"
        );
        assert!(
            !creature_swim_state(
                true,
                boundary - CREATURE_SWIM_EXIT_BAND - 1e-4,
                boundary,
                flags
            ),
            "below the band it leaves"
        );
        assert!(
            !creature_swim_state(true, f32::MIN, boundary, flags),
            "no liquid at all leaves"
        );
    }

    /// Losing the flag mid-water (a charm ending) stops the swim at any depth (`0x6031eb`).
    #[test]
    fn losing_the_flag_mid_water_stops_the_swim_at_any_depth() {
        let boundary = swim_enter_depth(SEA_GIANT_H);
        assert!(
            creature_swim_state(true, 100.0, boundary, PLAYER_CONTROLLED),
            "charmed and deep: swimming"
        );
        assert!(
            !creature_swim_state(true, 100.0, boundary, NO_FLAGS),
            "charm ends, still 100 yd down: the reference stops it anyway"
        );
    }

    /// Flags 0 before the descriptor block lands cannot enter; the real flags then can.
    #[test]
    fn an_unresolved_descriptor_cannot_enter_but_is_not_stuck() {
        let boundary = swim_enter_depth(SEA_GIANT_H);
        assert!(!creature_swim_state(false, 100.0, boundary, NO_FLAGS));
        assert!(creature_swim_state(
            false,
            100.0,
            boundary,
            USE_SWIM_ANIMATION
        ));
    }
}

/// A Player walked by a ground spline across a hollow is grounded like a creature, and the bodies
/// that must not be; the trench floor is flat under the whole mid-path window.
#[cfg(test)]
mod server_moved_players {
    use std::time::{Duration, Instant};

    use avian3d::prelude::*;
    use benilla_assets::coords::wow_to_bevy;
    use benilla_protocol::EntityKind;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use super::{ground_clamp_creatures, ground_derived, CreatureSwimming, GroundClamped, Spline};
    use crate::net::{Embodied, NetEntity, RemoteMotion};
    use benilla_world::collision::ColliderEpoch;

    /// The rims the waypoints stand on, and the trench floor 2.5 yd below, within the probe.
    const RIM_Z: f32 = 10.0;
    const FLOOR_Y: f32 = 7.5;

    /// The two waypoints, raw WoW, both on a rim: the chord is level at [`RIM_Z`].
    const RIM_A: [f32; 3] = [0.0, 9.0, RIM_Z];
    const RIM_B: [f32; 3] = [0.0, -9.0, RIM_Z];

    /// A ground strip: the `(bevy x, bevy y)` profile extruded ±5 along Bevy Z, faces up.
    fn ground_strip(app: &mut App, profile: &[(f32, f32)]) -> Entity {
        let mut verts = Vec::new();
        let mut tris = Vec::new();
        for (i, &(x, y)) in profile.iter().enumerate() {
            verts.push(Vec3::new(x, y, -5.0));
            verts.push(Vec3::new(x, y, 5.0));
            if i > 0 {
                let b = (i as u32 - 1) * 2;
                tris.push([b, b + 1, b + 3]);
                tris.push([b, b + 3, b + 2]);
            }
        }
        app.world_mut()
            .spawn((
                RigidBody::Static,
                Collider::trimesh(verts, tris),
                Transform::default(),
            ))
            .id()
    }

    /// The hollow, and one `kind` body on the chord over its floor.
    fn hollow(kind: EntityKind) -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<benilla_world::collision::MoverTraceExclusions>();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>().init_resource::<ColliderEpoch>();
        app.add_message::<crate::creature_anim::HardLanding>();
        benilla_world::world_point::init_world_point_resources(app.world_mut());
        // The body a walker's swept step sweeps.
        app.insert_resource(crate::player::PlayerCapsule(Collider::capsule(
            crate::player::CAPSULE_RADIUS,
            crate::player::CAPSULE_HEIGHT - 2.0 * crate::player::CAPSULE_RADIUS,
        )));
        app.finish();
        app.cleanup();
        // rim ─╮        ╭─ rim
        //      ╰────────╯   the flat floor the chord flies over
        ground_strip(
            &mut app,
            &[(-9.0, RIM_Z), (-3.0, FLOOR_Y), (3.0, FLOOR_Y), (9.0, RIM_Z)],
        );
        let body = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind,
                    display_id: None,
                    scale: 1.0,
                },
                // Mid-chord: what the sampler writes half-way between the two rims.
                Transform::from_translation(wow_to_bevy([0.0, 0.0, RIM_Z])),
                super::FromBlock,
            ))
            .id();
        app.update(); // seats Position/Rotation and the collider trees
        (app, body)
    }

    /// A plain ground walk, as `SMSG_MONSTER_MOVE` sends for a bot or a charged or feared player.
    fn walking(app: &mut App, e: Entity) {
        app.world_mut().entity_mut(e).insert(Spline {
            deck: None,
            final_facing: benilla_protocol::MonsterMoveFacing::None,
            points: vec![RIM_A, RIM_B],
            start: Instant::now(),
            duration: Duration::from_secs(4),
            id: 77,
            grounded: true,
            run_mode: true,
        });
    }

    fn relayed() -> RemoteMotion {
        RemoteMotion {
            wow_pos: [0.0, 0.0, RIM_Z],
            orientation: 0.0,
            flags: crate::creature_anim::move_flags::FORWARD,
            pitch: 0.0,
            speed: 7.0,
            vertical_velocity: 0.0,
            jump_xy_vel: [0.0; 2],
            fall_start: None,
            pending: std::collections::VecDeque::new(),
            relay: Default::default(),
            last_apply_ms: 0.0,
            last_apply_pos: [0.0; 3],
            fired_at_ms: None,
        }
    }

    fn clamp(app: &mut App) {
        app.world_mut()
            .run_system_once(ground_clamp_creatures)
            .expect("run the clamp");
    }

    fn y_of(app: &App, e: Entity) -> f32 {
        app.world().get::<Transform>(e).unwrap().translation.y
    }

    /// On the trench floor to a millimetre: the ray's answer carries float error, a seat does not.
    #[track_caller]
    fn assert_grounded(app: &App, e: Entity, why: &str) {
        let y = y_of(app, e);
        assert!(
            (y - FLOOR_Y).abs() < 1e-3,
            "{why}: expected the trench floor {FLOOR_Y}, got {y}"
        );
    }

    /// A Player on a ground spline is grounded exactly like a Unit on the same path.
    #[test]
    fn a_bot_walking_a_hollow_is_put_on_the_ground_not_the_chord() {
        for kind in [EntityKind::Player, EntityKind::Unit] {
            let (mut app, body) = hollow(kind);
            walking(&mut app, body);
            assert_eq!(
                y_of(&app, body),
                RIM_Z,
                "{kind:?}: the chord is where the server's spline puts it — the symptom"
            );

            clamp(&mut app);
            assert_grounded(
                &app,
                body,
                &format!("{kind:?}: a grounded spline's Z is the terrain's, not the wire's"),
            );
            assert_eq!(
                app.world().get::<GroundClamped>(body).unwrap().seat_y,
                RIM_Z,
                "{kind:?}: the seat stays the server's pose, never the answer we just wrote"
            );
        }
    }

    /// A flying path keeps its own Z for a player too: `0x616cec` reads the flags, not the kind.
    #[test]
    fn a_flying_path_is_left_alone() {
        let (mut app, body) = hollow(EntityKind::Player);
        app.world_mut().entity_mut(body).insert(Spline {
            deck: None,
            final_facing: benilla_protocol::MonsterMoveFacing::None,
            points: vec![RIM_A, RIM_B],
            start: Instant::now(),
            duration: Duration::from_secs(4),
            id: 78,
            grounded: false,
            run_mode: true,
        });
        clamp(&mut app);
        assert_eq!(y_of(&app, body), RIM_Z, "a flight owns its own altitude");
    }

    /// Between paths a bot stays grounded: once `sample_splines` drops the finished spline, the
    /// [`GroundClamped`] memo carries membership, as nothing is known to undo `0x619ca0`'s link.
    /// The path's end keeps the walked Z, its end point 2.5 yd up being under 3 yd from it
    /// (`0x616d60`, `fcomp 9.0` at `0x616d90`).
    #[test]
    fn a_bot_stays_grounded_between_paths() {
        let (mut app, body) = hollow(EntityKind::Player);
        walking(&mut app, body);
        clamp(&mut app);
        assert_grounded(&app, body, "mid-path");

        // The path finished: the sampler wrote its end point, at the chord's level, and took the
        // spline away.
        app.world_mut().entity_mut(body).remove::<Spline>();
        set_y(&mut app, body, RIM_Z);
        clamp(&mut app);
        assert_grounded(&app, body, "the path's end keeps its walked Z");
        clamp(&mut app);
        assert_grounded(&app, body, "and stands");
        // Still ours: the next path is grounded from its first frame.
        walking(&mut app, body);
        clamp(&mut app);
        assert_grounded(
            &app,
            body,
            "a body the server has moved once stays ours to ground until the relay takes it back",
        );
    }

    /// A path whose end point stands 3 yd or more from the walked pose snaps the mover onto it
    /// (`0x616da3`-`0x616db7`).
    #[test]
    fn a_path_ending_3_yd_from_its_walk_snaps_to_its_end_point() {
        let (mut app, body) = hollow(EntityKind::Unit);
        walking(&mut app, body);
        clamp(&mut app);
        assert_grounded(&app, body, "mid-path");
        app.world_mut().entity_mut(body).remove::<Spline>();
        let far = FLOOR_Y + 3.01;
        set_y(&mut app, body, far);
        clamp(&mut app);
        assert_eq!(y_of(&app, body), far, "3 yd on: the end point");
        let near = FLOOR_Y + 2.99;
        walking(&mut app, body);
        clamp(&mut app);
        app.world_mut().entity_mut(body).remove::<Spline>();
        set_y(&mut app, body, near);
        clamp(&mut app);
        assert_grounded(&app, body, "under 3 yd: the walked Z");
    }

    fn set_y(app: &mut App, e: Entity, y: f32) {
        app.world_mut()
            .get_mut::<Transform>(e)
            .unwrap()
            .translation
            .y = y;
    }

    /// The body we steer is the controller's, spline or not (`player::server_ride` owns its Y).
    #[test]
    fn the_body_we_steer_is_left_to_the_controller() {
        let (mut app, body) = hollow(EntityKind::Player);
        walking(&mut app, body);
        app.world_mut().entity_mut(body).insert(Embodied);
        clamp(&mut app);
        assert_eq!(y_of(&app, body), RIM_Z, "the controller owns its own body");
        assert!(
            app.world().get::<GroundClamped>(body).is_none(),
            "and it never joins the derived set, so it cannot inherit membership later"
        );
    }

    /// A remote player is the relay's streamed in, and a server path's while one drives it, its
    /// [`RemoteMotion`] riding under the path as the reference's one mover does (`+0xa4` on the
    /// `CMovement`), until a relayed move takes it back: the path and the clamp's mark go.
    #[test]
    fn a_relayed_player_is_the_paths_until_the_relay_takes_it_back() {
        let (mut app, body) = hollow(EntityKind::Player);
        app.world_mut().entity_mut(body).insert(relayed());
        clamp(&mut app);
        assert_eq!(
            y_of(&app, body),
            RIM_Z,
            "streamed in, never moved by a path: not ours to ground"
        );

        walking(&mut app, body);
        clamp(&mut app);
        assert_grounded(
            &app,
            body,
            "a path drives it, its mover state under the path",
        );
        assert_eq!(
            app.world().get::<RemoteMotion>(body).unwrap().wow_pos[2],
            benilla_assets::coords::bevy_to_wow(
                app.world().get::<Transform>(body).unwrap().translation
            )[2],
            "and the mover stands where the clamp put it"
        );

        app.world_mut()
            .entity_mut(body)
            .remove::<Spline>()
            .remove::<GroundClamped>()
            .get_mut::<Transform>()
            .unwrap()
            .translation
            .y = RIM_Z;
        clamp(&mut app);
        assert_eq!(y_of(&app, body), RIM_Z, "the relay's again");
    }

    /// A creature whose mover moves itself keeps the height its own step gave it, its mover's
    /// included: a fall's is the arc's (`0x635b00`), and a clamp that wrote it would flatten the
    /// arc. Stopped by the relay, it stands where it was sent (`0x618c30` starts no fall); under a
    /// path it is the clamp's again.
    #[test]
    fn a_creature_moving_itself_keeps_its_own_height() {
        use crate::creature_anim::move_flags::{FALLING, FORWARD};
        let mover_z = |app: &App, e| app.world().get::<RemoteMotion>(e).unwrap().wow_pos[2];
        for flags in [FALLING, FORWARD] {
            let (mut app, body) = hollow(EntityKind::Unit);
            app.world_mut()
                .entity_mut(body)
                .insert(RemoteMotion { flags, ..relayed() });
            clamp(&mut app);
            assert_eq!(y_of(&app, body), RIM_Z, "{flags:#x}: its own step's height");
            assert_eq!(mover_z(&app, body), RIM_Z, "{flags:#x}: and its mover's");

            app.world_mut().get_mut::<RemoteMotion>(body).unwrap().flags = 0;
            clamp(&mut app);
            for _ in 0..60 {
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(Duration::from_millis(16));
                clamp(&mut app);
            }
            assert_eq!(
                y_of(&app, body),
                RIM_Z,
                "{flags:#x}, then stopped: it stands"
            );
            assert_eq!(mover_z(&app, body), RIM_Z, "{flags:#x}: and its mover");
        }

        let (mut app, body) = hollow(EntityKind::Unit);
        app.world_mut().entity_mut(body).insert(relayed());
        walking(&mut app, body);
        clamp(&mut app);
        assert_grounded(&app, body, "a path drives it, whatever its mover's flags");
    }

    /// A swimming body keeps its wire Z, a Player included.
    #[test]
    fn a_swimming_bot_keeps_its_wire_z() {
        let (mut app, body) = hollow(EntityKind::Player);
        walking(&mut app, body);
        app.world_mut().entity_mut(body).insert(CreatureSwimming);
        clamp(&mut app);
        assert_eq!(
            y_of(&app, body),
            RIM_Z,
            "in liquid the wire Z IS the depth — the reference keeps Δz on SWIMMING too"
        );
    }

    /// The swim mark walks the clamp's population: a dry world unmarks a splined player but not a
    /// relayed one, whose flag is the wire's. PLAYER_CONTROLLED (bit 3) is on every player object.
    #[test]
    fn the_swim_mark_reaches_a_bot_and_not_a_relayed_player() {
        let (mut app, bot) = hollow(EntityKind::Player);
        walking(&mut app, bot);
        app.world_mut().entity_mut(bot).insert(CreatureSwimming);

        let stream = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_translation(wow_to_bevy([0.0, 0.0, RIM_Z])),
                CreatureSwimming,
                relayed(),
            ))
            .id();

        app.world_mut()
            .run_system_once(super::mark_swimming_creatures)
            .expect("run the swim mark");

        assert!(
            app.world().get::<CreatureSwimming>(bot).is_none(),
            "a splined player is the mark's to derive — dry ground unmarks it"
        );
        assert!(
            app.world().get::<CreatureSwimming>(stream).is_some(),
            "a relayed player's swim state is the wire's; the mark must not touch it"
        );
        assert!(
            crate::player::may_swim(0x8),
            "PLAYER_CONTROLLED alone admits a player to the depth decision (0x60310b bit 3)"
        );
    }

    /// The subject rule as a table, with a GameObject and the ways a Player leaves the set.
    #[test]
    fn the_subject_rule() {
        let unit = |splined, memo, embodied| {
            ground_derived(EntityKind::Unit, splined, memo, embodied, false)
        };
        let player = |splined, memo, embodied| {
            ground_derived(EntityKind::Player, splined, memo, embodied, false)
        };
        // A creature is ours walking or idle.
        assert!(unit(true, true, false));
        assert!(unit(false, false, false));
        // A possessed creature is the controller's.
        assert!(!unit(true, true, true));
        assert!(!unit(false, false, true));
        // One whose mover moves itself is its own, unless a path drives it.
        assert!(!ground_derived(EntityKind::Unit, false, true, false, true));
        assert!(ground_derived(EntityKind::Unit, true, true, false, true));

        assert!(player(true, false, false), "a bot's first path");
        assert!(
            player(false, true, false),
            "and every frame after it, until a relayed move"
        );
        assert!(
            !player(false, false, false),
            "before anything moves it, and under the relay stream"
        );
        assert!(!player(true, true, true), "the body we steer");

        for kind in [EntityKind::GameObject, EntityKind::Corpse] {
            assert!(
                !ground_derived(kind, true, true, false, false),
                "{kind:?} sits at the Z it was authored at"
            );
        }
    }
}

/// A unit inside a GameObject's outward-wound collision box (Galen Goodward's cage), idle and
/// walking, where every face is a backface; a walker on a hill; re-basing on a new path.
#[cfg(test)]
mod inside_a_hull {
    use std::time::{Duration, Instant};

    use avian3d::prelude::*;
    use benilla_protocol::EntityKind;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use super::{ground_clamp_creatures, GroundClamped, Spline};
    use crate::net::NetEntity;
    use benilla_world::collision::ColliderEpoch;

    /// Galen's cage over its terrain: box floor 0.4 yd up, lid 2.72 yd (`G_Cage.mdx`, z
    /// 0.398..2.724 at size 1), and his seat 0.07 over the box floor.
    const TERRAIN_Y: f32 = 22.0;
    const BOX_FLOOR_Y: f32 = TERRAIN_Y + 0.4;
    const LID_Y: f32 = TERRAIN_Y + 2.72;
    const SEAT_Y: f32 = BOX_FLOOR_Y + 0.07;
    const HALF: f32 = 1.43;

    /// A 30×30 up-wound quad at `y` around the origin.
    fn floor_at(app: &mut App, y: f32) -> Entity {
        floor_around(app, Vec3::new(0.0, y, 0.0))
    }

    fn floor_around(app: &mut App, c: Vec3) -> Entity {
        let (x, y, z) = (c.x, c.y, c.z);
        let verts = vec![
            Vec3::new(x - 15.0, y, z - 15.0),
            Vec3::new(x + 15.0, y, z - 15.0),
            Vec3::new(x + 15.0, y, z + 15.0),
            Vec3::new(x - 15.0, y, z + 15.0),
        ];
        app.world_mut()
            .spawn((
                RigidBody::Static,
                Collider::trimesh(verts, vec![[0u32, 2, 1], [0, 3, 2]]),
                Transform::default(),
            ))
            .id()
    }

    /// A closed box hull with every triangle wound outward, checked per triangle: a face wound
    /// inward would be a hole and pass these tests for the wrong reason.
    fn box_hull(app: &mut App, min: Vec3, max: Vec3) -> Entity {
        let c = |i: usize| {
            Vec3::new(
                if i & 1 == 0 { min.x } else { max.x },
                if i & 2 == 0 { min.y } else { max.y },
                if i & 4 == 0 { min.z } else { max.z },
            )
        };
        let verts: Vec<Vec3> = (0..8).map(c).collect();
        let centre = (min + max) * 0.5;
        // Each face as its four corner indices; the diagonal split below, then the outward flip.
        const FACES: [[u32; 4]; 6] = [
            [0, 1, 3, 2], // y = min
            [4, 5, 7, 6], // y = max
            [0, 1, 5, 4], // z = min
            [2, 3, 7, 6], // z = max
            [0, 2, 6, 4], // x = min
            [1, 3, 7, 5], // x = max
        ];
        let mut tris = Vec::new();
        for f in FACES {
            for [a, b, d] in [[f[0], f[1], f[2]], [f[0], f[2], f[3]]] {
                let (va, vb, vd) = (verts[a as usize], verts[b as usize], verts[d as usize]);
                let n = (vb - va).cross(vd - va);
                let outward = n.dot((va + vb + vd) / 3.0 - centre) > 0.0;
                tris.push(if outward { [a, b, d] } else { [a, d, b] });
            }
        }
        app.world_mut()
            .spawn((
                RigidBody::Static,
                Collider::trimesh(verts, tris),
                Transform::default(),
            ))
            .id()
    }

    fn world() -> App {
        let mut app = App::new();
        app.init_resource::<benilla_world::collision::MoverTraceExclusions>();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>().init_resource::<ColliderEpoch>();
        app.add_message::<crate::creature_anim::HardLanding>();
        benilla_world::world_point::init_world_point_resources(app.world_mut());
        // The body a walker's swept step sweeps.
        app.insert_resource(crate::player::PlayerCapsule(Collider::capsule(
            crate::player::CAPSULE_RADIUS,
            crate::player::CAPSULE_HEIGHT - 2.0 * crate::player::CAPSULE_RADIUS,
        )));
        app.finish();
        app.cleanup();
        app
    }

    /// The cage on its terrain, and a unit spawned at Galen's seat inside it.
    fn caged() -> (App, Entity) {
        let mut app = world();
        floor_at(&mut app, TERRAIN_Y);
        box_hull(
            &mut app,
            Vec3::new(-HALF, BOX_FLOOR_Y, -HALF),
            Vec3::new(HALF, LID_Y, HALF),
        );
        let npc = spawn_unit(&mut app, Vec3::new(0.0, SEAT_Y, 0.0));
        app.update();
        (app, npc)
    }

    fn spawn_unit(app: &mut App, at: Vec3) -> Entity {
        app.world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_translation(at),
                super::FromBlock,
            ))
            .id()
    }

    /// `n` frames of 16 ms: the frame clock moves on, then the clamp; an idle create's fall plays.
    fn fall_frames(app: &mut App, n: usize) {
        for _ in 0..n {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(16));
            clamp(app);
        }
    }

    fn clamp(app: &mut App) {
        app.world_mut()
            .run_system_once(ground_clamp_creatures)
            .expect("run the clamp");
    }

    fn y_of(app: &App, e: Entity) -> f32 {
        app.world().get::<Transform>(e).unwrap().translation.y
    }

    /// A grounded path on `e`; the tests move the transform one "frame" at a time themselves.
    fn path(app: &mut App, e: Entity, id: u32, a: [f32; 3], b: [f32; 3], secs: u64) {
        app.world_mut().entity_mut(e).insert(Spline {
            deck: None,
            final_facing: benilla_protocol::MonsterMoveFacing::None,
            points: vec![a, b],
            start: Instant::now(),
            duration: Duration::from_secs(secs),
            id,
            grounded: true,
            run_mode: true,
        });
    }

    /// Idle inside the box, its create's fall passes the box's backface floor to the terrain,
    /// never the lid.
    #[test]
    fn an_idle_unit_inside_a_closed_hull_is_never_put_on_its_lid() {
        let (mut app, npc) = caged();
        clamp(&mut app);
        fall_frames(&mut app, 60);
        let y = y_of(&app, npc);
        assert!(
            y < BOX_FLOOR_Y + 0.1,
            "inside the box, not on it: got {y}, the lid is at {LID_Y}"
        );
        assert!(
            (y - TERRAIN_Y).abs() < 1e-3,
            "the fall passes the box's backface floor to the terrain: got {y}"
        );
        assert_eq!(
            app.world().get::<GroundClamped>(npc).unwrap().seat_y,
            SEAT_Y,
            "the seat stays the server's, never the answer just written"
        );
    }

    /// Walking inside the box meets only backfaces, so the unit keeps its floor.
    #[test]
    fn a_walker_inside_a_closed_hull_keeps_its_floor() {
        let (mut app, npc) = caged();
        clamp(&mut app);
        fall_frames(&mut app, 60); // its create's fall lands it
        let start = y_of(&app, npc);
        path(&mut app, npc, 1, [0.0, 0.0, SEAT_Y], [0.0, 1.0, SEAT_Y], 2);
        // Twelve "frames" of a slow walk across the box, the chord at the seat's height.
        for i in 1..=12 {
            let z = -0.6 + i as f32 * 0.1;
            let mut t = app.world_mut().get_mut::<Transform>(npc).unwrap();
            t.translation = Vec3::new(0.0, SEAT_Y, z);
            clamp(&mut app);
            let y = y_of(&app, npc);
            assert!(
                y < BOX_FLOOR_Y + 0.1,
                "frame {i}: still inside the box, got {y} (lid {LID_Y})"
            );
            assert!(
                (y - start).abs() < 0.05,
                "frame {i}: walking level ground keeps its height, got {y} from {start}"
            );
        }
    }

    /// A walker rides a hill its chord cuts under: each step starts from the surface it stood on.
    #[test]
    fn a_walker_rides_a_hill_its_chord_cuts_under() {
        let mut app = world();
        // A 3-yd hill of 30° over ±5 yd, then flat: the profile in x, extruded across z.
        let profile: [(f32, f32); 5] = [
            (-20.0, 0.0),
            (-5.0, 0.0),
            (0.0, 2.9),
            (5.0, 0.0),
            (20.0, 0.0),
        ];
        let mut verts = Vec::new();
        let mut tris = Vec::new();
        for (i, &(x, y)) in profile.iter().enumerate() {
            verts.push(Vec3::new(x, y, -10.0));
            verts.push(Vec3::new(x, y, 10.0));
            if i > 0 {
                let b = (i as u32 - 1) * 2;
                tris.push([b, b + 1, b + 3]);
                tris.push([b, b + 3, b + 2]);
            }
        }
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(verts, tris),
            Transform::default(),
        ));
        let npc = spawn_unit(&mut app, Vec3::new(-6.0, 0.0, 0.0));
        app.update();
        clamp(&mut app);
        // The chord runs flat at y = 0 from x = −6 to +6: under the hill the whole way.
        path(&mut app, npc, 7, [-6.0, 0.0, 0.0], [6.0, 0.0, 0.0], 4);
        let mut peak = f32::MIN;
        for i in 1..=120 {
            let x = -6.0 + i as f32 * 0.1;
            let mut t = app.world_mut().get_mut::<Transform>(npc).unwrap();
            t.translation = Vec3::new(x, 0.0, 0.0);
            clamp(&mut app);
            let y = y_of(&app, npc);
            let surface = if x.abs() < 5.0 {
                2.9 * (1.0 - x.abs() / 5.0)
            } else {
                0.0
            };
            assert!(
                y >= surface - 0.05,
                "frame {i} at x={x:.1}: under the hill ({y} vs surface {surface:.2})"
            );
            peak = peak.max(y);
        }
        assert!(peak > 2.5, "the walker climbed the hill: peak {peak}");
    }

    /// The shipped `G_Cage.mdx` hull at its spawn (guid 29361), the terrain under it, and a unit
    /// at Galen's spawn. Skips without client data.
    #[test]
    fn galens_cage_from_the_shipped_hull_grounds_him_inside() {
        use benilla_assets::coords::wow_to_bevy;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let hull = benilla_formats::load_m2_collision_hull(&mut chain, "World\\Goober\\G_Cage.mdx")
            .expect("the cage hull");
        assert_eq!(hull.positions.len(), 8, "one box");
        let verts: Vec<Vec3> = hull.positions.iter().map(|p| wow_to_bevy(*p)).collect();
        let tris: Vec<[u32; 3]> = hull
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        let mut app = world();
        const TERRAIN: f32 = 21.958;
        let under_cage = wow_to_bevy([-9898.3, -3724.76, TERRAIN]);
        floor_around(&mut app, under_cage);
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(verts, tris),
            Transform {
                translation: wow_to_bevy([-9898.3, -3724.76, 21.9428]),
                rotation: super::super::gameobject_rotation(
                    Some([0.0, 0.0, 0.909961, 0.414694]),
                    0.0,
                ),
                ..default()
            },
        ));
        let npc = spawn_unit(&mut app, wow_to_bevy([-9898.53, -3724.63, 22.4164]));
        app.update();
        clamp(&mut app);
        fall_frames(&mut app, 30);
        let y = y_of(&app, npc);
        assert!(
            (y - TERRAIN).abs() < 1e-3,
            "the fall passes the cage's own floor to the terrain: got {y} (seat 22.42, lid 24.67)"
        );
    }

    /// A new path re-bases from the server's Z (`0x7c6420`): a walker's memo under a late floor
    /// does not carry into its next path.
    #[test]
    fn a_new_path_starts_again_from_the_seat() {
        let mut app = world();
        floor_at(&mut app, 0.0);
        let npc = spawn_unit(&mut app, Vec3::new(0.0, 0.1, 0.0));
        app.update();
        // Walking on the terrain, the building's floor 2 yd up not yet built.
        path(&mut app, npc, 1, [0.0, 0.0, 2.1], [4.0, 0.0, 2.1], 2);
        clamp(&mut app);
        assert!(
            (y_of(&app, npc) - 0.0).abs() < 1e-3,
            "first frame: from the seat, onto terrain"
        );
        for i in 1..=5 {
            let mut t = app.world_mut().get_mut::<Transform>(npc).unwrap();
            t.translation = Vec3::new(i as f32 * 0.1, 2.1, 0.0);
            clamp(&mut app);
        }
        // The floor lands under a walker mid-path: the path continues where it stood (under it).
        floor_at(&mut app, 2.0);
        app.world_mut().resource_mut::<ColliderEpoch>().bump();
        app.update();
        let mut t = app.world_mut().get_mut::<Transform>(npc).unwrap();
        t.translation = Vec3::new(0.6, 2.1, 0.0);
        clamp(&mut app);
        assert!(
            y_of(&app, npc) < 1.0,
            "mid-path the walker continues from where it stood: {}",
            y_of(&app, npc)
        );
        // The next packet starts a new path from the server's Z on the floor: re-based.
        path(&mut app, npc, 2, [0.6, 0.0, 2.1], [4.0, 0.0, 2.1], 2);
        let mut t = app.world_mut().get_mut::<Transform>(npc).unwrap();
        t.translation = Vec3::new(0.7, 2.1, 0.0);
        clamp(&mut app);
        assert!(
            (y_of(&app, npc) - 2.0).abs() < 1e-3,
            "a new path is seated from the server's own Z: {}",
            y_of(&app, npc)
        );
    }
}

/// Where a walked path leaves the unit's yaw: its last leg's tangent, or the packet's final facing.
#[cfg(test)]
mod final_facing_tests {
    use std::f32::consts::{FRAC_PI_2, PI};
    use std::time::{Duration, Instant};

    use benilla_assets::coords::wow_to_bevy;
    use benilla_protocol::{CreateSpline, MonsterMoveFacing};
    use bevy::prelude::*;

    use super::super::super::GuidIndex;
    use super::{create_spline, monster_move_spline, sample_splines, Spline};
    use crate::transport::TransportRider;

    /// Two points along +X (orientation 0), 20 yd in 10 s.
    fn along_x() -> Vec<[f32; 3]> {
        vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0]]
    }

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<GuidIndex>()
            .add_systems(Update, sample_splines);
        app
    }

    /// Back-dates `spline` past its whole duration.
    fn ended(mut spline: Spline) -> Spline {
        spline.start = Instant::now() - spline.duration - Duration::from_secs(1);
        spline
    }

    /// The spline, run to its end on a fresh unit by one `sample_splines`.
    fn run_to_the_end(spline: Spline) -> (App, Entity) {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn((Transform::default(), ended(spline)))
            .id();
        app.update();
        (app, e)
    }

    #[track_caller]
    fn assert_yaw(app: &App, e: Entity, yaw: f32) {
        let q = app.world().get::<Transform>(e).unwrap().rotation;
        let got = q.to_euler(EulerRot::YXZ).0;
        assert!(
            crate::creature_anim::wrap_pi(got - yaw).abs() < 1e-4,
            "expected yaw {yaw}, got {got}"
        );
    }

    fn walk(facing: MonsterMoveFacing) -> Spline {
        monster_move_spline(along_x(), 1, false, 10_000, false, true, facing, None).expect("a walk")
    }

    /// A smoothed unit is not snapped at the end: the path leaves it on its tangent (0) and the
    /// display smoother turns it to the final facing, half the gap on the first pump (`0x600cd0`).
    /// A body the smoother does not govern (here: no `NetEntity`) shows the facing at once.
    #[test]
    fn a_unit_turns_to_its_final_facing_through_the_smoother() {
        use crate::net::ObjectStore;
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<GuidIndex>()
            .add_systems(
                Update,
                (sample_splines, super::super::facing::drive_display_facing).chain(),
            );
        let e = app
            .world_mut()
            .spawn((
                crate::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                ObjectStore::default(),
                Transform::default(),
                ended(walk(MonsterMoveFacing::Angle(FRAC_PI_2))),
            ))
            .id();
        app.update();
        assert!(app.world().get::<Spline>(e).is_none(), "the path is over");
        assert_yaw(&app, e, FRAC_PI_2 / 2.0);
        for _ in 0..16 {
            app.update();
        }
        assert_yaw(&app, e, FRAC_PI_2);
    }

    /// An evade's home path ends in `Angle(π)`: the unit rests facing π, not along its last leg
    /// (0 here), and the spline is gone.
    #[test]
    fn a_path_ends_at_its_final_angle() {
        let (app, e) = run_to_the_end(walk(MonsterMoveFacing::Angle(PI)));
        assert_yaw(&app, e, PI);
        assert!(app.world().get::<Spline>(e).is_none(), "the path is over");
    }

    /// No final facing keeps the last leg's direction (+X is yaw 0).
    #[test]
    fn a_path_without_a_facing_ends_on_its_travel_direction() {
        let (app, e) = run_to_the_end(walk(MonsterMoveFacing::None));
        assert_yaw(&app, e, 0.0);
        assert!(app.world().get::<Spline>(e).is_none());
    }

    /// While the path is still being walked the tangent rules, whatever the final facing is.
    #[test]
    fn a_path_still_walked_faces_its_tangent() {
        let mut spline = walk(MonsterMoveFacing::Angle(PI));
        spline.start = Instant::now() - Duration::from_secs(5);
        let mut app = app();
        let e = app.world_mut().spawn((Transform::default(), spline)).id();
        app.update();
        assert_yaw(&app, e, 0.0);
        assert!(app.world().get::<Spline>(e).is_some());
    }

    /// A `Spot` is the heading from where the path ends (20, 0) to the point.
    #[test]
    fn a_path_ends_facing_its_spot_from_the_last_point() {
        let (app, e) = run_to_the_end(walk(MonsterMoveFacing::Spot([20.0, 5.0, 0.0])));
        assert_yaw(&app, e, FRAC_PI_2);
    }

    /// A `Target` resolves where the path ends, against the unit's position then: the target
    /// stands at (20, -5) when the path ends, so the unit faces -π/2, not where it stood at the
    /// packet; an unstreamed target leaves the tangent.
    #[test]
    fn a_target_resolves_against_its_position_when_the_path_ends() {
        let mut app = app();
        let target = app
            .world_mut()
            .spawn(Transform::from_translation(wow_to_bevy([20.0, -5.0, 0.0])))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(0x42, target);
        let e = app
            .world_mut()
            .spawn((
                Transform::default(),
                ended(walk(MonsterMoveFacing::Target(0x42))),
            ))
            .id();
        let lost = app
            .world_mut()
            .spawn((
                Transform::default(),
                ended(walk(MonsterMoveFacing::Target(0x99))),
            ))
            .id();
        app.update();
        assert_yaw(&app, e, -FRAC_PI_2);
        assert_yaw(&app, lost, 0.0);
    }

    /// A unit streamed in mid-path keeps its create block's facing to the end.
    #[test]
    fn a_create_block_path_ends_at_its_final_angle() {
        let create = |facing| CreateSpline {
            path: along_x(),
            id: 7,
            time_passed_ms: 9_000,
            duration_ms: 12_000,
            flying: false,
            cyclic: false,
            run_mode: true,
            facing,
        };
        let spline = create_spline(create(MonsterMoveFacing::Angle(PI))).expect("a live walk");
        let (app, e) = run_to_the_end(spline);
        assert_yaw(&app, e, PI);

        let plain = create_spline(create(MonsterMoveFacing::None)).expect("a live walk");
        let (app, e) = run_to_the_end(plain);
        assert_yaw(&app, e, 0.0);
    }

    /// A deck path ending at a `Target` heads from its deck-local end (20, 0) to the target's
    /// world position (20, 50), whatever the deck's own pose: the frames mix as at `0x61a8c1`.
    #[test]
    fn a_deck_path_ending_at_a_target_heads_from_its_local_end_to_the_world_target() {
        let mut app = app();
        let target = app
            .world_mut()
            .spawn(Transform::from_translation(wow_to_bevy([20.0, 50.0, 0.0])))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(0x42, target);
        let spline = monster_move_spline(
            along_x(),
            1,
            false,
            10_000,
            false,
            true,
            MonsterMoveFacing::Target(0x42),
            Some(9),
        )
        .expect("a deck walk");
        let e = app
            .world_mut()
            .spawn((
                Transform::from_translation(wow_to_bevy([1000.0, 1000.0, 0.0])),
                ended(spline),
                TransportRider {
                    transport_guid: 9,
                    local_pos: [0.0; 3],
                    local_orientation: 0.0,
                },
            ))
            .id();
        app.update();
        let rider = app.world().get::<TransportRider>(e).unwrap();
        assert_eq!(rider.local_orientation, FRAC_PI_2);
    }

    /// A deck path rests its rider at a deck-local facing: an `Angle` as sent, a `Spot` as the
    /// heading from the deck-local end to the point as sent.
    #[test]
    fn a_deck_path_ends_at_its_final_local_orientation() {
        for (facing, want) in [
            (MonsterMoveFacing::Angle(PI), PI),
            (MonsterMoveFacing::Spot([20.0, 5.0, 0.0]), FRAC_PI_2),
        ] {
            let spline =
                monster_move_spline(along_x(), 1, false, 10_000, false, true, facing, Some(9))
                    .expect("a deck walk");
            let mut app = app();
            let e = app
                .world_mut()
                .spawn((
                    Transform::default(),
                    ended(spline),
                    TransportRider {
                        transport_guid: 9,
                        local_pos: [0.0; 3],
                        local_orientation: 0.0,
                    },
                ))
                .id();
            app.update();
            let rider = app.world().get::<TransportRider>(e).unwrap();
            assert_eq!(rider.local_orientation, want, "{facing:?}");
            assert!(app.world().get::<Spline>(e).is_none());
        }
    }
}
