//! The player's mover, one [`step`] a frame: the frame's commands (jump, knockback, air nudge,
//! root, the settle hold, water walking) and the move itself through the reference's resolution
//! layer (`benilla_collision::assemble`, `0x634040`) over the body's facets. Remote movers and
//! path walkers resolve their own bodies through [`resolve_body`].

use benilla_assets::coords::wow_to_bevy;
use bevy::prelude::*;

use super::{
    move_trace, Player, CAPSULE_HEIGHT, FEATHER_TERMINAL_VELOCITY, GRAVITY, GROUND_PROBE,
    HOVER_CLIMB_RATE, HOVER_HEIGHT, JUMP_SPEED, LAND_PROBE, TERMINAL_VELOCITY,
    WATER_WALK_PITCH_FLOOR,
};

/// The trace-mask arm `0x6315f0` as a predicate: the liquid surface [`step`] may stand on this
/// frame, or `None`. Its three gates, in the reference's order:
/// - `water_walking` (`0x631610`) ORs the two ADT liquid layers into the walk trace's class mask
///   (`0x63162e`), which is the whole of the flag: the surface is swept geometry at its raw Z.
/// - `!swimming` (`0x631617`): the swim trace takes the same layers as a bound above (`0x6320fe`),
///   so the grant does not eject a swimmer, who stands on the water once the depth compare ends
///   SWIMMING under `0.75·h − 1/36` (`0x6030c0`). Levitate still lands a swimmer on the water:
///   the hover grant jumps the body first (`0x61a620`), clearing SWIMMING.
/// - `mover_pitch` strictly above [`WATER_WALK_PITCH_FLOOR`] (`0x63161e`): aiming lower drops the
///   layers and sinks the body into the swim, the reference's way back into the water.
pub(super) fn water_floor(
    water_walking: bool,
    swimming: bool,
    mover_pitch: f32,
    surface_y: Option<f32>,
) -> Option<f32> {
    (water_walking && !swimming && mover_pitch > WATER_WALK_PITCH_FLOOR)
        .then_some(surface_y)
        .flatten()
}

/// What [`step`] decided, for the move flags and the wire that follow it in `control`.
pub(super) struct Outcome {
    /// The settle hold while the world streams in after a teleport: frozen, gravity off.
    pub held: bool,
    /// Supported and not rising this frame.
    pub grounded: bool,
    /// A jump took off this frame.
    pub jumped: bool,
    /// The take-off was a knockback's, which also sets [`Self::jumped`]; the wire answers it with
    /// `CMSG_MOVE_KNOCK_BACK_ACK` alone. `MSG_MOVE_JUMP`'s one emission site is the jump arm
    /// (`0x615ed1`), and vmangos flags a JUMP this fast as `CHEAT_TYPE_OVERSPEED_JUMP`, the jump
    /// check it does not exempt during a knockback (`MovementAnticheat.cpp:650`).
    pub knocked: bool,
    /// The standstill-jump air nudge fired, which re-seeds the frozen airborne direction flags.
    pub air_nudged: bool,
    /// The walkable floor's collider: the snap's hit when it ran, else the classify's. Standing on
    /// a transport's collider attaches the mover to its frame.
    pub ground: Option<Entity>,
    /// The world query gate refused the step ([`super::edge`]): nothing resolved, the speeds and
    /// the fall clock hold, and the frame's time is reported skipped (`0x634154` → `0x615ae0`).
    pub gated: bool,
}

/// Advance the player mover one frame, writing its position and velocities.
pub(super) fn step(
    player: &mut Player,
    time: &Time,
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    moving: bool,
    dir: Vec3,
    speed: f32,
    want_jump: bool,
    wire_jump: bool,
    knockback: Option<Vec3>,
    water_floor: Option<f32>,
    nudge_speed: f32,
) -> Outcome {
    let dt = time.delta_secs();
    let input_horiz = if moving {
        dir.normalize() * speed
    } else {
        Vec3::ZERO
    };
    let half_h = Vec3::Y * (CAPSULE_HEIGHT * 0.5);
    let mut center = player.pos + half_h;
    let terminal = if player.modes.feather_fall {
        FEATHER_TERMINAL_VELOCITY
    } else {
        TERMINAL_VELOCITY
    };

    // No direction or fall bit (`0x200f`): the substep loop resolves nothing (`0x634100`), so a
    // body standing where its last step left it neither collides, classifies nor starts a fall.
    // `SetPitch` aimed under the water-walk floor starts that fall itself (`0x7c6f70`).
    let dives = player.modes.water_walking
        && !player.swimming
        && player.mover_pitch <= WATER_WALK_PITCH_FLOOR;
    let idle = !player.settling
        && !moving
        && !want_jump
        && !wire_jump
        && knockback.is_none()
        && !player.airborne_prev
        && !dives;
    if let Some((_, ground)) = player.rest.filter(|&(at, _)| idle && at == player.pos) {
        player.vel_y = 0.0;
        player.horiz_vel = Vec3::ZERO;
        return Outcome {
            held: false,
            grounded: true,
            jumped: false,
            knocked: false,
            air_nudged: false,
            ground,
            gated: false,
        };
    }
    player.rest = None;

    // The world query gate for a body falling into the frame, whose mode at the substep loop is
    // FALLING: a refused query leaves it hanging before anything could land it, its speed and fall
    // clock kept. A knockback is a command ahead of the loop, so it is flown and gated below; the
    // settle hold and a root run no substep (`0x634100`). The air nudge is a command too
    // (`0x7c6afc`), so it shapes the box and takes effect in the hang.
    if player.airborne_prev && knockback.is_none() && !player.settling && !player.modes.rooted {
        let nudge = (moving && !player.arc_dirs_set).then(|| dir.normalize_or_zero() * nudge_speed);
        let (_, mean_vy) = fall_step(player.vel_y, dt, terminal);
        let sweep = super::edge::Sweep::Fall {
            drop: -mean_vy * dt,
        };
        let horiz = nudge.unwrap_or(player.horiz_vel);
        if !super::edge::may_resolve(world, player.pos, horiz * dt, sweep, player.collision_body) {
            if nudge.is_some() {
                player.horiz_vel = horiz;
                player.arc_dirs_set = true;
            }
            return Outcome {
                held: false,
                grounded: false,
                jumped: false,
                knocked: false,
                air_nudged: nudge.is_some(),
                ground: None,
                gated: true,
            };
        }
    }

    // A hovering body rests [`HOVER_HEIGHT`] up, so the water floor's reach grows by it.
    let hover_offset = if player.modes.hover {
        HOVER_HEIGHT
    } else {
        0.0
    };
    let base_reach = if player.airborne_since.is_some() {
        LAND_PROBE
    } else {
        GROUND_PROBE
    };
    let ground_reach = hover_offset + base_reach;
    // The settle hold after a teleport or login: the world streams in over several frames, so the
    // body is frozen with gravity off. The terrain streamer releases it on the destination's
    // residency, never on ground contact, which a flyer or a swimmer never makes.
    let held = player.settling;
    // Rooted, nothing moves the body: `SetRoot` (`0x7c7340`) clears FALLING (`0x7c6290`) and the
    // direction bits, so the dispatcher (`0x634040`) skips the fall integrator (`0x635b00`) and the
    // walk resolver returns on a step under `2^-20`. A root caught mid-air hangs until `ClearRoot`
    // (`0x7c7370`) starts the fall (`0x7c61c0`, which refuses while rooted, `0x7c61d6`).
    let anchored = !held && player.modes.rooted;
    if anchored {
        // `SetRoot` ends the fall (`0x7c6290`): a body rooted mid-air hangs, not falling.
        player.ref_body.st.flags = (player.ref_body.st.flags & !FALLING_BIT) | ROOT_BIT;
    } else if player.ref_body.st.flags & ROOT_BIT != 0 {
        // `ClearRoot` starts a fall (`0x7c7370` → `0x7c61c0`); on the ground it lands at once.
        player.ref_body.st.flags &= !ROOT_BIT;
        if !held {
            arm_reference_fall(player);
        }
    }
    // The near-teleport arrival and the active-mover switch start a fall from rest (`0x7c61c0`
    // through `0x7c61e4`): an arrival holds the body until its ground streams in, and a body's
    // first frame is its switch, so both leave it falling at 0, and it lands where the world has a
    // floor.
    if held || player.ref_body.st.radius == 0.0 {
        arm_reference_fall(player);
    }
    // A standing body leaves every frame with no vertical speed, so one it enters with was
    // launched outside the mover, as `SetHover`'s seed out of a swim (`0x7c6261`): the fall starts
    // at that speed.
    if !held
        && !player.airborne_prev
        && player.vel_y != 0.0
        && player.ref_body.st.flags & FALLING_BIT == 0
    {
        arm_reference_fall(player);
        player.ref_body.st.fa0 = -player.vel_y;
        player.launch_vz = player.vel_y;
    }
    // Grounded is the reference mover's FALLING bit, kept across frames: the walk resolver elects a
    // fall (`0x7c61f0`) and the airborne loop ends one (`0x7c6290`); nothing probes the ground.
    let grounded = !held && !player.airborne_prev && player.ref_body.st.flags & FALLING_BIT == 0;

    let mut jumped = false;
    let mut knocked = false;
    if held || anchored {
        // Frozen by the settle hold or the root: no gravity, no momentum. A knockback here is
        // dropped, not deferred, and `knocked` stays false so no ack goes out; the reference drops
        // one under root too (`0x615c71`), and vmangos sends none to a rooted unit.
        player.vel_y = 0.0;
        player.horiz_vel = Vec3::ZERO;
    } else if let Some(launch) = knockback {
        // The knockback: the server aims the jump and we fly it, both axes absolute in world XY
        // whatever the facing or keys; `MSG_MOVE_FALL_LAND` ends it, and with it vmangos's
        // knockback grace (`MovementAnticheat.cpp:698`). Hover refuses only the keyboard jump
        // (`0x7c623a`), and
        // vmangos's gate tests stun, root and a live spline, never FALLING (`Unit.cpp:10192`).
        player.vel_y = launch.y;
        player.launch_vz = launch.y;
        player.horiz_vel = Vec3::new(launch.x, 0.0, launch.z);
        player.steep_support = false;
        jumped = true;
        knocked = true;
        // The launch plants FORWARD in the direction nibble (`0x617a18`) whatever its speed, so
        // even a vertical knockback never steers, and `knock_arc` keeps FORWARD on the wire.
        player.arc_dirs_set = true;
        player.knock_arc = true;
    } else if grounded {
        player.vel_y = 0.0;
        // Hover refuses the keyboard jump silently, the first test in `CMovement::Jump`
        // (`0x7c623a`): the key's replay passes `Jump(1)` (`0x615eba`) and drops a refusal
        // (`0x615ec5`), so no `MSG_MOVE_JUMP` and no retry. `wire_jump` is `Jump(0)`, which skips
        // the test (`0x7c6236`), so a hover grant can launch the hovering body. The mount flourish
        // is diverted upstream in `control` (`0x60dea0`), so hover does not gate it.
        if (want_jump && !player.modes.hover) || wire_jump {
            player.vel_y = JUMP_SPEED;
            player.launch_vz = JUMP_SPEED;
            player.steep_support = false;
            jumped = true;
            // A moving jump is locked to its momentum; a standing one may steer once.
            player.arc_dirs_set = moving;
        }
    } else if !player.airborne_prev {
        // A step-off: `StartFalling(0)` launches at exactly 0, which the wire tail sends and the
        // FALLINGFAR legs split on; the nibble seeds from the keys.
        player.launch_vz = 0.0;
        player.arc_dirs_set = moving;
    }

    // The fall step runs on every airborne frame, the take-off's included: the reference evaluates
    // its arc in closed form from `t = 0` at `StartFalling`. Feather fall swaps only the terminal
    // speed (`0x7c5d20`). `vel_y` keeps the end-of-step speed that the next frame and the wire
    // read; `fall_mean_vy` is the exact rate to move at ([`fall_step`]).
    let mut fall_mean_vy = player.vel_y;
    // The speed the commands left, which a refused substep keeps.
    let vel_y_cmd = player.vel_y;
    if !held && !anchored && (jumped || !grounded) {
        let (end_vy, mean_vy) = fall_step(player.vel_y, dt, terminal);
        player.vel_y = end_vy;
        fall_mean_vy = mean_vy;
    }
    let mut air_nudged = false;
    // The `!anchored` terms keep a body rooted mid-jump stopped dead instead of coasting.
    if knocked {
        // The launch owns both axes: a knockback from standing is still `grounded` this frame, and
        // the walk arm would hand the horizontal back to the keys.
    } else if grounded && !anchored {
        player.horiz_vel = input_horiz;
    } else if !held && !anchored && moving && !player.arc_dirs_set {
        // Air control: one nudge for a jump taken standing, re-seeding the airborne direction
        // flags. The reference opens it only while the direction nibble (`+0x40 & 0xf`) is clear
        // (`0x7c6afc`, guarding the `arg = 1` openers of `0x7c5a20`/`0x7c5c20`); `nudge_speed` is
        // the live `min(walk, run)` (`0x7c4c90(1)`).
        player.horiz_vel = dir.normalize_or_zero() * nudge_speed;
        air_nudged = true;
        // The press sets the nibble, so there is no second steer.
        player.arc_dirs_set = true;
    }

    // The gate for a body that was not falling: a take-off, a step-off or a knockback enters the
    // substep loop FALLING, a walk with its direction bits; a still, grounded body runs none.
    let falling = jumped || !grounded;
    if !held && !anchored && (knocked || !player.airborne_prev) && (falling || moving) {
        let sweep = if falling {
            super::edge::Sweep::Fall {
                drop: -fall_mean_vy * dt,
            }
        } else {
            super::edge::Sweep::Walk
        };
        if !super::edge::may_resolve(
            world,
            player.pos,
            player.horiz_vel * dt,
            sweep,
            player.collision_body,
        ) {
            player.vel_y = vel_y_cmd;
            if jumped || knocked {
                // The launch made the body FALLING before the refused substep: its arc starts
                // here and is flown once the query completes.
                start_reference_fall(player, player.launch_vz, 0, player.pos.y);
            }
            player.airborne_prev = falling;
            return Outcome {
                held: false,
                grounded: !falling,
                jumped,
                knocked,
                air_nudged,
                // The walk's ground is the resolver's answer, and a refused frame resolved none.
                ground: None,
                gated: true,
            };
        }
    }

    let pre_move = center;
    let mut ground_entity = None;
    let mut gated_now = false;
    let mut started_fall = false;
    let mut resolved = false;
    if !held && !anchored {
        let (r, ground) = resolve_reference(
            player,
            world,
            dt,
            jumped || knocked,
            water_floor,
            input_horiz,
        );
        gated_now = r.gated;
        started_fall = r.started_fall;
        resolved = r.substeps > 0;
        ground_entity = ground;
        center = player.pos + half_h;
    }
    let falling_now = !held && !anchored && player.ref_body.st.flags & FALLING_BIT != 0;
    if started_fall {
        // A step-off: `StartFalling(0)` launches at exactly 0, which the wire tail sends and the
        // FALLINGFAR legs split on; the nibble seeds from the keys.
        player.launch_vz = 0.0;
        player.arc_dirs_set = moving;
    }
    if falling_now {
        // The arc's speed and the locked heading as the resolver left them: a wall met in the
        // air takes speed off `+0x84` (`0x635600`), and the next frame flies on with what is left.
        player.vel_y = -reference_fall_speed(&player.ref_body.st);
        let st = &player.ref_body.st;
        let h = wow_to_bevy([st.f68 * st.f84, st.f6c * st.f84, 0.0]);
        if !knocked && !jumped {
            player.horiz_vel = Vec3::new(h.x, 0.0, h.z);
        }
    } else if !held {
        player.vel_y = 0.0;
    }
    player.steep_support = player.ref_body.st.flags & STEEP_SUPPORT_BIT != 0;
    // The launch frame still reads grounded, so the jump's wire goes out from the ground.
    let mut grounded = if jumped || knocked {
        grounded
    } else {
        !falling_now
    };
    let on_walkable = grounded && !held;

    // The water floor, after the slide: a body landing on water crosses more than [`LAND_PROBE`]
    // in a frame. Down is the reference's snap with its hover arm, `z − max(L − 1, 0)`
    // (`0x636e52`, `0x636e74`), yielding to a walkable collider, the nearer floor; up is the
    // rate-limited climb below (`0x636fa1`). The one push up is ours: the body may not end the
    // frame under the surface, which the reference's swept surface never lets it reach, and only
    // a body that is not rising is caught, so a hover launch under the waterline flies clear.
    // `SetPitch`'s standstill dive kick (`0x7c6f70`) is the idle gate's `dives`: the frame
    // resolves, and with the layers dropped the body sinks.
    let lift_from = center.y;
    if let Some(surface) = water_floor {
        let feet = center.y - half_h.y;
        let rest = surface + hover_offset;
        if feet < surface && player.vel_y <= 0.0 {
            center.y = surface + half_h.y;
            player.vel_y = 0.0;
            grounded = true;
        } else if !on_walkable && feet > rest && feet - surface <= ground_reach {
            center.y = rest + half_h.y;
            player.vel_y = 0.0;
            grounded = true;
        }
    }

    // The hover climb is the walk resolver's own second pass (`0x636fa1`-`0x6370f1`), run with
    // the hover bit on a frame that resolves; a frame that resolves nothing (no direction bits,
    // `0x634100`) still lifts a hovering body here, at the same rate, so the two never both run.
    // The water is one more floor under it, nearest wins.
    if hover_offset > 0.0 && !held && !anchored && !resolved {
        let feet = center - half_h;
        let solid = world
            .ray_body(feet + Vec3::Y * 0.01, Dir3::NEG_Y, HOVER_HEIGHT + 1.0)
            .map(|h| (h.distance - 0.01).max(0.0));
        let water = water_floor.map(|s| (feet.y - s).max(0.0));
        if let Some(clearance) = [solid, water].into_iter().flatten().reduce(f32::min) {
            if clearance < HOVER_HEIGHT {
                center.y += (HOVER_HEIGHT - clearance).min(HOVER_CLIMB_RATE * dt);
                player.vel_y = player.vel_y.max(0.0); // climbing, not falling
            }
        }
    }
    // The water and hover lifts run on idle frames too, so a lifting body is not yet at rest.
    let lifted = center.y != lift_from;

    player.pos = center - half_h;
    move_trace::frame(move_trace::Frame {
        y_in: pre_move.y - half_h.y,
        y_out: player.pos.y,
        dx: (center - pre_move).xz().length(),
        grounded,
        on_walkable,
        moving,
        vel_y: player.vel_y,
        snap: None,
        climb: None,
        anchored,
    });

    // The mover's own airborne record: a launch frame counts though the body still stands, or the
    // next frame reads as a fresh step-off and re-seeds the arc.
    player.airborne_prev = !held && !anchored && (jumped || knocked || !grounded);
    if !player.airborne_prev && !held {
        // Land the reference body too: the water floor and the hover lift can stand it up.
        player.ref_body.st.flags &= !FALLING_BIT;
    }
    let ground = if grounded && !held {
        ground_entity
    } else {
        None
    };
    player.rest =
        (grounded && !held && !anchored && !jumped && !lifted).then_some((player.pos, ground));
    Outcome {
        held,
        grounded,
        jumped,
        knocked,
        air_nudged,
        ground,
        gated: gated_now,
    }
}

/// The reference mover's flags: FALLING, the steep-support bit, the falling-far latch, slow fall,
/// hover, swimming.
pub(super) const FALLING_BIT: u32 = 0x2000;
const SWIMMING_BIT: u32 = 0x0020_0000;
/// Swimming or flag 0x800: the free-move resolver's movers (`0x6341b6`).
const FREE_MOVE_BITS: u32 = 0x0020_0800;
const STEEP_SUPPORT_BIT: u32 = 0x0400_0000;
const FALLING_FAR_BIT: u32 = 0x4000;
const SLOW_FALL_BIT: u32 = 0x2000_0000;
const HOVER_BIT: u32 = 0x4000_0000;
const ROOT_BIT: u32 = 0x1000;

/// Start the reference body's fall from outside the mover, where a command or a packet launches
/// it (a breach out of the water, the server's fall): `StartFalling` (`0x7c61f0`) at `launch_vz`
/// (Bevy, up positive) `fall_ms` ago from the height `start_y` (Bevy Y), the mover airborne.
pub(super) fn start_reference_fall(
    player: &mut Player,
    launch_vz: f32,
    fall_ms: u32,
    start_y: f32,
) {
    arm_reference_fall(player);
    let st = &mut player.ref_body.st;
    st.fa0 = -launch_vz;
    st.f78 = fall_ms as i32;
    st.f7c = start_y;
    player.airborne_prev = true;
}

/// End the reference body's fall from outside the mover (`StopFalling`, `0x7c6290`): entering a
/// swim, or the server ending the fall.
pub(super) fn stop_reference_fall(player: &mut Player) {
    player.ref_body.st.flags &= !(FALLING_BIT | FALLING_FAR_BIT);
    player.airborne_prev = false;
}

/// The world query `0x6721b0` for [`benilla_collision::assemble`]: the body's facets, keeping the
/// owners of the last list so the facet the walk ended on names its collider.
struct ReferenceWorld<'a, 'w, 's> {
    world: &'a benilla_world::collision::WorldCollision<'w, 's>,
    mask: u32,
    facets: benilla_world::collision::reference::Facets,
    /// The liquid surface (WoW z) a water-walker stands on: the reference ORs the liquid classes
    /// into the solid query (`0x63162e`, class 0x30000), so the surface is listed as floor.
    ///
    /// Deviation: the surface is listed as one flat quad over the query box at the height the
    /// controller already answers ([`water_floor`]), not the liquid's own facets, because benilla
    /// queries liquid rather than sweeping it, and that height is what every other water rule here
    /// reads.
    water: Option<f32>,
    /// Colliders the query leaves out: a carrier push's own transport.
    excluded: Vec<Entity>,
}

impl benilla_collision::assemble::World for ReferenceWorld<'_, '_, '_> {
    fn query(
        &mut self,
        gate: ([f32; 3], [f32; 3]),
        min: [f32; 3],
        max: [f32; 3],
        out: &mut Vec<benilla_collision::resolve_clip::HitRecord>,
    ) -> bool {
        let ok = self.world.query_facets_excluding(
            gate,
            min,
            max,
            self.mask,
            &self.excluded,
            &mut self.facets,
        );
        if let Some(z) = self.water.filter(|z| (min[2]..=max[2]).contains(z)) {
            // The surface as two upward facets over the query box, wound as a floor.
            let (x0, y0, x1, y1) = (min[0] - 1.0, min[1] - 1.0, max[0] + 1.0, max[1] + 1.0);
            let corners = [[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]];
            for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
                let (a, b, c) = (corners[a], corners[b], corners[c]);
                let plane = benilla_collision::resolve_toolkit::plane_from_points(&a, &b, &c);
                self.facets
                    .records
                    .push(benilla_collision::resolve_clip::HitRecord {
                        normal: plane.n,
                        d: plane.d,
                        basis: [a, b, c],
                    });
                self.facets.owners.push(Entity::PLACEHOLDER);
            }
        }
        out.clear();
        out.extend_from_slice(&self.facets.records);
        ok
    }
}

/// `StartFalling(0)` (`0x7c61f0(0)`) on the reference body: FALLING set, 0x200000 and 0x4000000
/// cleared, the fall clock zeroed, the arc launched at 0 from the current height.
pub(super) fn arm_reference_fall(player: &mut Player) {
    let body = &mut player.ref_body;
    body.st.radius = player.collision_body.radius;
    body.st.flags = (body.st.flags & 0xfbdf_ffff) | FALLING_BIT;
    body.st.f78 = 0;
    body.st.fa0 = 0.0;
    body.st.f7c = benilla_assets::coords::bevy_to_wow(player.pos)[2];
}

/// The gravity fields of the reference body, as `0x7c5d20`/`0x7c5e70` read them.
fn reference_cm(
    st: &benilla_collision::resolve_integrator::IntegState,
    t_ms: u32,
) -> benilla_collision::gravity_fall::Cm {
    benilla_collision::gravity_fall::Cm {
        flags: st.flags,
        fall_time_ms: t_ms,
        fall_vel: st.fa0,
        field_18: st.pos[2],
        field_7c: st.f7c,
        terminal_land: TERMINAL_VELOCITY,
        terminal_swim: FEATHER_TERMINAL_VELOCITY,
    }
}

/// `GetCurrentFallSpeed` (`0x7c5d70`): the arc's downward speed at the fall clock.
pub(crate) fn reference_fall_speed(st: &benilla_collision::resolve_integrator::IntegState) -> f32 {
    benilla_collision::gravity_fall::gravity_over_falltime(&reference_cm(st, st.f78 as u32))
}

/// `0x7c6140(+0x78 + ms)`: the drop the reference body's fall still has to make over `ms`.
fn reference_fall_drop(st: &benilla_collision::resolve_integrator::IntegState, ms: i32) -> f32 {
    let t = st.f78.wrapping_add(ms) as u32;
    benilla_collision::gravity_fall::fall_displacement_ms_transport(
        &reference_cm(st, t),
        t,
        st.pos[2],
    ) as f32
}

/// The reference body's shape and limits for this frame, from the player's model.
fn shape_reference_body(player: &mut Player) {
    let body = &mut player.ref_body;
    body.st.radius = player.collision_body.radius;
    body.height = player.collision_height.0;
    body.step_height = player.collision_body.step;
    body.player_driven = true;
    // `0x7c61b0`'s default hover rise.
    body.hover_rise = HOVER_CLIMB_RATE;
    body.st.vmax_land = TERMINAL_VELOCITY;
    body.st.vmax_swim = FEATHER_TERMINAL_VELOCITY;
    body.st.pos = benilla_assets::coords::bevy_to_wow(player.pos);
}

/// One swim stroke through the reference layer: `CMovement::ResolveDisplacement` (`0x634040`)
/// with the swimming bit 0x200000, which dispatches to the free-move resolver (`0x634640`), over
/// the stroke's velocity `vel` (Bevy) for this frame's whole milliseconds; writes `player.pos`.
pub(super) fn resolve_swim(
    player: &mut Player,
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    dt: f32,
    vel: Vec3,
) {
    use benilla_assets::coords::bevy_to_wow;
    let total = dt * 1000.0 + player.ms_carry;
    let ms = total.floor().max(0.0);
    player.ms_carry = total - ms;
    let ms = ms as i32;
    shape_reference_body(player);
    let body = &mut player.ref_body;
    // A stroke's direction bit keeps `0x634100`'s gate open; an idle swimmer runs no substep.
    body.st.flags = SWIMMING_BIT | if vel == Vec3::ZERO { 0 } else { 0x1 };
    if ms == 0 || vel == Vec3::ZERO {
        return;
    }
    let v = bevy_to_wow(vel);
    let secs = ms as f32 / 1000.0;
    let disp = [v[0] * secs, v[1] * secs, v[2] * secs];
    let mut q = ReferenceWorld {
        world,
        mask: benilla_world::collision::WorldCollision::UNIT_MOVER_CLASS,
        facets: Default::default(),
        water: None,
        excluded: Vec::new(),
    };
    let mut buf = Vec::new();
    benilla_collision::assemble::resolve(body, disp, ms, &mut buf, &mut q, reference_fall_drop);
    player.pos = wow_to_bevy(body.st.pos);
}

/// The reference's substep caller (`0x616de0`) around `CMovement::ResolveDisplacement`
/// (`0x634040`, [`benilla_collision::assemble::resolve`]): a pass that ends early, on a changed
/// current speed `+0x84` (a landing a wall slowed, a fall restarted at rest), has resolved only
/// part of `ms`, and the caller runs the time left again on the displacement the mover's new state
/// gives (`0x7c5360`). A falling body flies its locked heading at the speed left; a standing one
/// takes its current speed again (`0x7c5c20(0)`) and walks at `walk()`, the velocity its direction
/// bits give (WoW x and y, yd/s), or stands when that is zero. The passes' answers are summed; the
/// ground record is the last pass's.
///
/// Deviation: at most [`MAX_PASSES`] passes, where the reference repeats until the time is spent,
/// because a body whose speed changed on every pass without using time would hold the frame for
/// good; the time then left is dropped.
fn resolve_passes(
    body: &mut benilla_collision::assemble::Body,
    q: &mut ReferenceWorld<'_, '_, '_>,
    mut disp: [f32; 3],
    ms: i32,
    mut walk: impl FnMut() -> [f32; 2],
) -> benilla_collision::assemble::Resolution {
    let mut buf = Vec::new();
    let mut out = benilla_collision::assemble::Resolution::default();
    let mut done = 0i32;
    for _ in 0..MAX_PASSES {
        let r = benilla_collision::assemble::resolve(
            body,
            disp,
            ms - done,
            &mut buf,
            q,
            reference_fall_drop,
        );
        done += r.ms as i32;
        out.ms += r.ms;
        out.gated = r.gated;
        out.started_fall |= r.started_fall;
        out.landed |= r.landed;
        out.speed_changed |= r.speed_changed;
        out.substeps += r.substeps;
        out.cache_misses += r.cache_misses;
        if r.substeps > 0 {
            out.ground_record = r.ground_record;
        }
        // The free-move resolver's caller keeps the step's own vertical (`0x616cfa`); only the
        // walk and the fall are re-run here.
        if done >= ms || !r.speed_changed || body.st.flags & FREE_MOVE_BITS != 0 {
            break;
        }
        let secs = (ms - done) as f32 / 1000.0;
        if body.st.flags & FALLING_BIT != 0 {
            let v = body.st.f84;
            disp = [body.st.f68 * v * secs, body.st.f6c * v * secs, 0.0];
        } else {
            let [x, y] = walk();
            let speed = x.hypot(y);
            body.st.flags &= !0xf;
            if speed == 0.0 {
                break;
            }
            body.st.flags |= 0x1;
            body.st.f84 = speed;
            body.st.f68 = x / speed;
            body.st.f6c = y / speed;
            disp = [x * secs, y * secs, 0.0];
        }
    }
    out
}

/// [`resolve_passes`]'s pass limit.
const MAX_PASSES: usize = 8;

/// A mover's whole step (`0x616de0`, [`resolve_passes`]) for a body other than the local player's
/// (a remote player's dead-reckoned step, a path walker's): `body` already holds its pose, flags
/// and motion; `water` is the liquid surface (WoW z) a water-walker stands on, `walk` the
/// velocity its direction bits give on the ground.
pub(crate) fn resolve_body(
    body: &mut benilla_collision::assemble::Body,
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    disp: [f32; 3],
    ms: i32,
    water: Option<f32>,
    walk: impl FnMut() -> [f32; 2],
) -> benilla_collision::assemble::Resolution {
    let mut q = ReferenceWorld {
        world,
        mask: benilla_world::collision::WorldCollision::UNIT_MOVER_CLASS
            | if water.is_some() {
                benilla_world::collision::WorldCollision::WATER_WALK_CLASS
            } else {
                0
            },
        facets: Default::default(),
        water,
        excluded: Vec::new(),
    };
    resolve_passes(body, &mut q, disp, ms, walk)
}

/// The transport's carrier push (`0x6343b0`): the rider's reference body swept from `from` to
/// `to` (Bevy), where the deck carries it, against the world without the transport's own colliders
/// `deck` (the push queries with the class word 0x111, no game object). The travel allowed, `None`
/// when the world under the box is not loaded (the push then moves nothing, as the reference
/// returns after a failed query).
pub(super) fn carrier_push(
    player: &mut Player,
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    from: Vec3,
    to: Vec3,
    deck: &[Entity],
) -> Option<f32> {
    use benilla_assets::coords::bevy_to_wow;
    let player_pos = player.pos;
    player.pos = from;
    shape_reference_body(player);
    player.pos = player_pos;
    carrier_sweep(
        &player.ref_body,
        world,
        bevy_to_wow(from),
        bevy_to_wow(to),
        deck,
    )
}

/// The carrier push's sweep (`0x6343b0`) for any carried body: `body`'s volume from `from` to
/// `to` (WoW axes) against the world without the transport's colliders `deck`. The travel allowed,
/// `None` when the world under the box is not loaded.
pub(crate) fn carrier_sweep(
    body: &benilla_collision::assemble::Body,
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    from: [f32; 3],
    to: [f32; 3],
    deck: &[Entity],
) -> Option<f32> {
    let delta = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let dist = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    if dist < 1.0e-6 {
        return Some(dist);
    }
    let mut swept = *body;
    swept.st.pos = from;
    let mut q = ReferenceWorld {
        world,
        mask: benilla_world::collision::WorldCollision::UNIT_MOVER_CLASS,
        facets: Default::default(),
        water: None,
        excluded: deck.to_vec(),
    };
    let u = [delta[0] / dist, delta[1] / dist, delta[2] / dist];
    benilla_collision::assemble::sweep_body(&swept, u, dist, &mut q).map(|(t, _)| t)
}

/// Whether a carrier push that allowed `t` of the deck's `want` yd stops the rider.
///
/// Deviation: a contact at the start of the sweep (travel under 1/720 yd) does not push, where the
/// reference stops the rider there, because benilla's world can overlap a deck at its berth (a
/// pier's collision through a docked boat's rail), which would push the rider off on every frame
/// of the docking.
pub(crate) fn carrier_stops(t: f32, want: f32) -> bool {
    t > 1.0 / 720.0 && t + 1.0e-4 < want
}

/// One sweep `0x632ba0` of the reference body straight down from the feet for `dist`: the travel
/// and the facet normal (WoW axes, z up) it met, the travel `dist` with nothing met, or `None` when
/// the world under the box is not loaded.
pub(super) fn probe_down(
    player: &mut Player,
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    dist: f32,
) -> Option<(f32, Option<[f32; 3]>)> {
    shape_reference_body(player);
    let mut q = ReferenceWorld {
        world,
        mask: benilla_world::collision::WorldCollision::UNIT_MOVER_CLASS,
        facets: Default::default(),
        water: None,
        excluded: Vec::new(),
    };
    benilla_collision::assemble::sweep_body(&player.ref_body, [0.0, 0.0, -1.0], dist, &mut q)
}

/// One frame of the reference mover: the body's flags and arc set from the frame's commands, then
/// the mover's step (`0x616de0`, [`resolve_passes`]) over the world, in whole milliseconds; writes
/// `player.pos` and returns the resolution and the collider of the facet the walk ended on.
/// `walk` is the velocity the held keys give on the ground (Bevy), which a body landed by a pass
/// that ended early walks the frame's rest at.
pub(super) fn resolve_reference(
    player: &mut Player,
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    dt: f32,
    launched: bool,
    water_floor: Option<f32>,
    walk: Vec3,
) -> (benilla_collision::assemble::Resolution, Option<Entity>) {
    use benilla_assets::coords::bevy_to_wow;
    let total = dt * 1000.0 + player.ms_carry;
    let ms = total.floor().max(0.0);
    player.ms_carry = total - ms;
    let ms = ms as i32;

    let falling = player.airborne_prev || launched || player.ref_body.st.flags & FALLING_BIT != 0;
    let horiz = bevy_to_wow(Vec3::new(player.horiz_vel.x, 0.0, player.horiz_vel.z));
    let speed = horiz[0].hypot(horiz[1]);
    shape_reference_body(player);
    let body = &mut player.ref_body;
    let mut flags = body.st.flags & (STEEP_SUPPORT_BIT | FALLING_FAR_BIT);
    if speed > 0.0 {
        flags |= 0x1;
    }
    if falling {
        flags |= FALLING_BIT;
    } else {
        flags &= !FALLING_FAR_BIT;
    }
    if player.modes.feather_fall {
        flags |= SLOW_FALL_BIT;
    }
    if player.modes.hover {
        // The walk resolver's settle and climb keep a hovering body a yard up (`0x636dd2`,
        // `0x636fa1`).
        flags |= HOVER_BIT;
    }
    body.st.flags = flags;
    if launched {
        // `0x7c6230`/the knockback: a fall from here at the launch speed, up negative.
        body.st.fa0 = -player.launch_vz;
        body.st.f78 = 0;
        body.st.f7c = body.st.pos[2];
        body.st.flags &= !STEEP_SUPPORT_BIT;
    }
    // The current speed `+0x84` and direction `+0x68`/`+0x6c` follow the frame's motion, walking
    // too: a fall the walk resolver starts mid-frame keeps them (`0x7c61f0` re-anchors from the
    // held keys), so a step-off carries the walk's speed and heading.
    body.st.f84 = speed;
    if speed > 0.0 {
        body.st.f68 = horiz[0] / speed;
        body.st.f6c = horiz[1] / speed;
    }
    body.st.support = [body.st.f68, body.st.f6c, 0.0];
    if ms == 0 || body.st.flags & 0x200f == 0 {
        return (Default::default(), None);
    }
    let secs = ms as f32 / 1000.0;
    let disp = [horiz[0] * secs, horiz[1] * secs, 0.0];
    let mut q = ReferenceWorld {
        world,
        mask: benilla_world::collision::WorldCollision::UNIT_MOVER_CLASS
            | if water_floor.is_some() {
                benilla_world::collision::WorldCollision::WATER_WALK_CLASS
            } else {
                0
            },
        facets: Default::default(),
        water: water_floor,
        excluded: Vec::new(),
    };
    let walk = bevy_to_wow(Vec3::new(walk.x, 0.0, walk.z));
    let r = resolve_passes(body, &mut q, disp, ms, || [walk[0], walk[1]]);
    player.pos = wow_to_bevy(body.st.pos);
    let ground = r
        .ground_record
        .and_then(|i| q.facets.owners.get(i).copied())
        .filter(|e| *e != Entity::PLACEHOLDER);
    if r.cache_misses > 0 || r.started_fall || r.landed {
        benilla_assets::trace::line(
            "move",
            &format!(
                "ref ms={ms} substeps={} misses={} fall={} land={} flags={:#x} z={:.3}",
                r.substeps, r.cache_misses, r.started_fall, r.landed, body.st.flags, body.st.pos[2]
            ),
        );
    }
    (r, ground)
}

/// One frame of the fall, exactly: the end-of-step vertical speed and the mean speed to move at,
/// whose `mean · dt` is the closed form `v₀·dt − ½g·dt²`. The reference evaluates its arc in closed
/// form from the launch every substep (`+0x7c − D(+0x78)`, `0x7c5e70`), so it cannot drift with
/// the frame rate, and nor can this. A step reaching terminal partway is split at `t_c`, since a
/// clamped mean would under-move it.
pub(crate) fn fall_step(v0: f32, dt: f32, terminal: f32) -> (f32, f32) {
    let unclamped = v0 - GRAVITY * dt;
    if unclamped >= -terminal {
        // Wholly inside the clamp: the mean of the endpoints, exact.
        return (unclamped, 0.5 * (v0 + unclamped));
    }
    if v0 <= -terminal {
        // At terminal for the whole step: constant velocity.
        return (-terminal, -terminal);
    }
    // The clamp engages partway: accelerate for `t_c`, then coast the remainder.
    let t_c = (v0 + terminal) / GRAVITY;
    let displacement = 0.5 * (v0 - terminal) * t_c - terminal * (dt - t_c);
    (-terminal, displacement / dt)
}

#[cfg(test)]
mod tests {

    /// [`frame`] for the other test modules.
    pub(super) fn frame_for_tests(
        world: &benilla_world::collision::WorldCollision,
        player: &mut Player,
        dir: Vec3,
        jump: bool,
    ) -> Outcome {
        frame(world, player, dir, jump)
    }

    /// [`standing`] for the other test modules.
    pub(super) fn standing_for_tests(player: Player) -> Player {
        standing(player)
    }

    /// [`world_from_profile`] for the other test modules.
    pub(super) fn world_for_tests(profile: &[(f32, f32)]) -> App {
        world_from_profile(profile)
    }

    /// A test body standing where it is placed: past the fall its active-mover switch starts
    /// (`0x7c61c0` through `0x7c61e4`), which a fresh [`Player`]'s first frame takes.
    fn standing(mut player: Player) -> Player {
        player.ref_body.st.radius = player.collision_body.radius;
        player
    }
    use super::super::GROUND_COS;
    use super::*;
    use crate::player::AIR_NUDGE_SPEED;
    use crate::player::CAPSULE_RADIUS;
    use avian3d::prelude::*;
    use bevy::ecs::system::RunSystemOnce;

    /// A headless world from a `(x, y)` polyline extruded across `z`, wound so every face's
    /// authored normal points up and back at the approaching body: faces are one-sided.
    fn world_from_profile(profile: &[(f32, f32)]) -> App {
        const W: f32 = 3.0;
        let mut app = App::new();
        // `WorldCollision` needs the mover's trace exclusions, which the world plugins insert.
        app.init_resource::<benilla_world::collision::MoverTraceExclusions>();
        // avian's collider backend reads `Assets<Mesh>` and `SceneSpawner` even without meshes.
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>();
        let (mut verts, mut tris) = (Vec::new(), Vec::new());
        for w in profile.windows(2) {
            let (&(x0, y0), &(x1, y1)) = (&w[0], &w[1]);
            let b = verts.len() as u32;
            verts.extend([
                Vec3::new(x0, y0, -W),
                Vec3::new(x1, y1, -W),
                Vec3::new(x1, y1, W),
                Vec3::new(x0, y0, W),
            ]);
            // (a, c, b) / (a, d, c): normal = (-dy, dx, 0), up for the flats and up-and-back for
            // the riser; the reverse winding would block nothing.
            tris.extend([[b, b + 2, b + 1], [b, b + 3, b + 2]]);
        }
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(verts, tris),
            Transform::default(),
        ));
        app.update(); // one frame builds Position/Rotation and the spatial-query trees
        app
    }

    fn player_capsule() -> Collider {
        Collider::capsule(CAPSULE_RADIUS, CAPSULE_HEIGHT - 2.0 * CAPSULE_RADIUS)
    }

    /// A headless world of the walking faces of the `wmo` placements on `map` within `half` yd of
    /// the WoW pin `(x, y)`, at their authored winding, as the WMO loader bakes them; `None`
    /// without an install.
    fn world_from_wmo(map: &str, wmo: &str, x: f32, y: f32, half: f32) -> Option<App> {
        use benilla_assets::coords::{placement_rotation, wow_to_bevy};
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let tiles = benilla_formats::MapTiles::load(&mut chain, map).expect("map tiles");
        let (tx, ty) = tiles.tile_at(x, y);
        let tile = benilla_formats::load_tile_mesh(&mut chain, map, tx, ty).expect("tile");
        let (lo, hi) = (
            wow_to_bevy([x + half, y + half, -1.0e4]),
            wow_to_bevy([x - half, y - half, 1.0e4]),
        );
        let inside = |v: Vec3| v.x >= lo.x && v.x <= hi.x && v.z >= lo.z && v.z <= hi.z;
        let (mut verts, mut tris) = (Vec::new(), Vec::new());
        for w in tile
            .wmos
            .iter()
            .filter(|w| w.model.to_lowercase().contains(wmo))
        {
            let placed = Transform {
                translation: wow_to_bevy(w.position),
                rotation: placement_rotation(w.rotation),
                scale: Vec3::ONE,
            };
            let stem = w.model.to_ascii_lowercase().replace('\\', "/");
            let stem = stem.strip_suffix(".wmo").unwrap_or(&stem).to_string();
            let mut group = 0;
            while let Ok(bytes) = chain.read_file(&format!("{stem}_{group:03}.wmo")) {
                let (mut pos, mut idx) = (Vec::new(), Vec::new());
                benilla_formats::accumulate_wmo_group_collision(&bytes, &mut pos, &mut idx);
                let at: Vec<Vec3> = pos
                    .iter()
                    .map(|p| placed.transform_point(wow_to_bevy(*p)))
                    .collect();
                for t in idx.as_chunks::<3>().0 {
                    let tri = t.map(|i| at[i as usize]);
                    if tri.iter().any(|&v| inside(v)) {
                        let b = verts.len() as u32;
                        verts.extend(tri);
                        tris.push([b, b + 1, b + 2]);
                    }
                }
                group += 1;
            }
        }
        assert!(!tris.is_empty(), "no {wmo} faces near ({x}, {y})");
        let mut app = App::new();
        app.init_resource::<benilla_world::collision::MoverTraceExclusions>();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>();
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(verts, tris),
            Transform::default(),
        ));
        app.update();
        Some(app)
    }

    /// A floor with a wall across it at `x = 5`, taller than any jump and facing the body.
    fn world_with_wall() -> App {
        world_from_profile(&[(-20.0, 0.0), (5.0, 0.0), (5.0, 10.0)])
    }

    #[test]
    fn a_jump_while_running_into_a_tall_wall_ends_on_its_launch_frame() {
        // The launch frame's first airborne sweep starts in contact with the wall, and the
        // airborne step's head-strike arm (`0x6351a0`) restarts the fall at rest (`0x633220`), so
        // the body lands where it stands. Along the wall the same jump flies its arc.
        let (into, along) = world_with_wall()
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut apex = [0.0f32; 2];
                for (k, dir) in [Vec3::X, Vec3::Z].into_iter().enumerate() {
                    let mut player = standing(Player {
                        pos: Vec3::new(3.0, 0.0, -2.5),
                        ..Default::default()
                    });
                    for _ in 0..60 {
                        frame(&world, &mut player, Vec3::X, false);
                    }
                    assert!(
                        player.pos.x > 4.6 && player.pos.y.abs() < 1.0e-3,
                        "the run ends standing at the wall: {}",
                        player.pos
                    );
                    assert!(frame(&world, &mut player, dir, true).jumped);
                    for _ in 0..35 {
                        apex[k] = apex[k].max(player.pos.y);
                        frame(&world, &mut player, dir, false);
                    }
                }
                (apex[0], apex[1])
            })
            .unwrap();
        assert!(into < 0.01, "into the wall the jump never rises: {into}");
        assert!(
            (along - 1.64).abs() < 0.05,
            "along the wall it flies its arc: {along}"
        );
    }

    #[test]
    fn a_landing_a_wall_slowed_walks_on_for_the_frames_rest() {
        // A body landing aslant against the wall: the airborne step takes speed off `+0x84`
        // (`0x635600`) and the landing ends `0x634040`'s loop on the changed speed with most of
        // the step unresolved; its caller `0x616de0` walks the time left at the keys' velocity.
        const MS: i32 = 20;
        let ((first_ms, first_changed, first_along), (whole_ms, whole_along)) = world_with_wall()
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                use benilla_assets::coords::bevy_to_wow;
                let heading = bevy_to_wow(Vec3::new(1.0, 0.0, 1.0).normalize());
                let along = bevy_to_wow(Vec3::Z);
                let body = || {
                    let mut b = benilla_collision::assemble::Body::default();
                    b.st.pos = bevy_to_wow(Vec3::new(5.0 - CAPSULE_RADIUS - 0.02, 0.004, 0.0));
                    b.st.radius = CAPSULE_RADIUS;
                    b.height = CAPSULE_HEIGHT;
                    b.step_height = 1.0;
                    b.player_driven = true;
                    b.hover_rise = HOVER_CLIMB_RATE;
                    b.st.vmax_land = TERMINAL_VELOCITY;
                    b.st.vmax_swim = FEATHER_TERMINAL_VELOCITY;
                    b.support_pt = [0.0, 0.0, 1.0];
                    b.st.flags = FALLING_BIT | 0x1;
                    b.st.f7c = b.st.pos[2];
                    b.st.fa0 = 3.0;
                    b.st.f84 = 7.0;
                    b.st.f68 = heading[0];
                    b.st.f6c = heading[1];
                    b
                };
                let secs = MS as f32 / 1000.0;
                let keys = [heading[0] * 7.0, heading[1] * 7.0];
                let disp = [keys[0] * secs, keys[1] * secs, 0.0];
                let travel = |b: &benilla_collision::assemble::Body| {
                    let from = body().st.pos;
                    (b.st.pos[0] - from[0]) * along[0] + (b.st.pos[1] - from[1]) * along[1]
                };
                let mut one = body();
                let mut q = ReferenceWorld {
                    world: &world,
                    mask: benilla_world::collision::WorldCollision::UNIT_MOVER_CLASS,
                    facets: Default::default(),
                    water: None,
                    excluded: Vec::new(),
                };
                let first = benilla_collision::assemble::resolve(
                    &mut one,
                    disp,
                    MS,
                    &mut Vec::new(),
                    &mut q,
                    reference_fall_drop,
                );
                assert!(first.landed && one.st.flags & FALLING_BIT == 0);
                let mut all = body();
                let whole = resolve_body(&mut all, &world, disp, MS, None, || keys);
                (
                    (first.ms, first.speed_changed, travel(&one)),
                    (whole.ms, travel(&all)),
                )
            })
            .unwrap();
        assert!(
            first_changed && first_ms < MS as u32 / 2,
            "the landing ends the first pass early: {first_ms} ms"
        );
        assert_eq!(whole_ms, MS as u32, "the step resolves its whole time");
        // 19 ms along the wall at 7·cos 45° is 0.094 yd.
        assert!(
            whole_along > first_along + 0.08,
            "and walks the rest along the wall: {whole_along} against {first_along}"
        );
    }

    #[test]
    fn a_body_stopped_on_a_stair_nosing_stands_on_the_tread() {
        // Stopped with its centre just past the second tread's nosing at the Trade District
        // auction house door, the body rests on the nosing's edge. Down there only the tread faces
        // the sweep (the riser is a backface), so the reference's record is the tread and the body
        // stands (`0x636ecf`); the contact normal is a 60° slant, and reading it dropped the body.
        let Some(mut world) = world_from_wmo("Azeroth", "stormwind.wmo", -8807.0, 652.0, 12.0)
        else {
            return;
        };
        let rows = world
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                use benilla_assets::coords::wow_to_bevy;
                let capsule = player_capsule();
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                // The second tread's nosing on the WoW line x = -8807.8: the first point up the
                // stairs whose floor is above 95.5.
                let floor = |y: f32| {
                    let top = wow_to_bevy([-8807.8, y, 99.0]);
                    world
                        .ray_body(top, Dir3::NEG_Y, 10.0)
                        .map(|h| top.y - h.distance)
                };
                let nosing = (0..300)
                    .map(|i| 650.5 + i as f32 * 0.01)
                    .find(|&y| floor(y).is_some_and(|z| z > 95.5))
                    .expect("the second tread");
                let mut player = standing(Player {
                    pos: wow_to_bevy([-8807.8, nosing - 0.29, 95.8]),
                    ..Default::default()
                });
                let half = Vec3::Y * (CAPSULE_HEIGHT * 0.5);
                let drop = world
                    .cast_body(&capsule, player.pos + half, Vec3::NEG_Y, 0.02)
                    .map_or(0.0, |h| h.distance);
                player.pos.y -= drop;
                let rest = player.pos.y;
                let rows: Vec<_> = (0..30)
                    .map(|_| {
                        let out = step(
                            &mut player,
                            &time,
                            &world,
                            false,
                            Vec3::X,
                            0.0,
                            false,
                            false,
                            None,
                            None,
                            AIR_NUDGE_SPEED,
                        );
                        (out.grounded, player.pos.y)
                    })
                    .collect();
                (rest, rows)
            })
            .unwrap();
        let (rest, rows) = rows;
        assert!(
            rest > 95.6,
            "the body must come to rest on the nosing: {rest}"
        );
        assert!(
            rows.iter()
                .all(|&(grounded, y)| grounded && (y - rest).abs() < 0.01),
            "a body at rest on a nosing stands there: rest {rest}, frames {rows:?}"
        );
    }

    #[test]
    fn a_body_stopped_anywhere_on_the_auction_house_stairs_stands_there() {
        // Stopped after every frame count of the climb, the body stands where it stopped: the
        // substep loop runs only for a direction or fall bit (`0x634100`), so nothing re-classifies
        // a stopped body's support or starts it falling, as a live tap at 95.24 once did.
        let Some(mut world) = world_from_wmo("Azeroth", "stormwind.wmo", -8807.0, 652.0, 12.0)
        else {
            return;
        };
        let moved = world
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                use benilla_assets::coords::wow_to_bevy;
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let dir = wow_to_bevy([0.0, 1.0, 0.0]);
                let mut moved = Vec::new();
                for walk in 1..60 {
                    let mut player = standing(Player {
                        pos: wow_to_bevy([-8807.8, 648.0, 94.42]),
                        ..Default::default()
                    });
                    let mut stopped = None;
                    for i in 0..walk + 20 {
                        let moving = i < walk;
                        let out = step(
                            &mut player,
                            &time,
                            &world,
                            moving,
                            dir,
                            7.0,
                            false,
                            false,
                            None,
                            None,
                            AIR_NUDGE_SPEED,
                        );
                        if i == walk {
                            stopped = Some(player.pos);
                        }
                        if i > walk && (!out.grounded || Some(player.pos) != stopped) {
                            moved.push((walk, i, out.grounded, stopped, player.pos));
                            break;
                        }
                    }
                }
                moved
            })
            .unwrap();
        assert!(moved.is_empty(), "stopped bodies that moved: {moved:?}");
    }

    #[test]
    fn short_presses_up_the_auction_house_stairs_never_leave_the_ground() {
        // The same stairs taken in taps, the reporter's "pressing forward a bit": every stop
        // rests the body on whatever edge it reached. The kerb's lip is shared by its top and its
        // 53° bevel, an edge tie ([`benilla_world`]'s `EDGE_TIE`); picking one face lifts it off.
        let Some(mut world) = world_from_wmo("Azeroth", "stormwind.wmo", -8807.0, 652.0, 12.0)
        else {
            return;
        };
        let rows = world
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                use benilla_assets::coords::wow_to_bevy;
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let mut player = standing(Player {
                    pos: wow_to_bevy([-8807.8, 648.0, 94.42]),
                    ..Default::default()
                });
                let dir = wow_to_bevy([0.0, 1.0, 0.0]);
                // Taps of 4 frames forward and 20 standing, until well onto the porch.
                (0..24 * 30)
                    .map(|i| {
                        let moving = i % 24 < 4;
                        let out = step(
                            &mut player,
                            &time,
                            &world,
                            moving,
                            dir,
                            7.0,
                            false,
                            false,
                            None,
                            None,
                            AIR_NUDGE_SPEED,
                        );
                        (moving, out.grounded, player.pos.y)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap();
        let airborne: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.1)
            .map(|(i, r)| (i, r.0, r.2))
            .collect();
        assert!(
            airborne.is_empty(),
            "no frame of a tapped climb may leave the ground: {airborne:?}"
        );
        assert!(
            rows.last().unwrap().2 > 96.1,
            "the taps must reach the porch: {:?}",
            rows.last()
        );
    }

    /// The three gates of `0x6315f0`; the pitch gate is strict, so −37.0° exactly sinks.
    #[test]
    fn the_water_is_geometry_only_while_all_three_gates_hold() {
        const SURFACE: f32 = 12.5;
        let eps = 1.0e-4;
        assert_eq!(water_floor(true, false, 0.0, Some(SURFACE)), Some(SURFACE));
        assert_eq!(
            water_floor(true, false, WATER_WALK_PITCH_FLOOR + eps, Some(SURFACE)),
            Some(SURFACE),
            "just shallower than -37 deg still walks on water"
        );
        assert_eq!(
            water_floor(true, false, WATER_WALK_PITCH_FLOOR, Some(SURFACE)),
            None,
            "-37.0 deg exactly is EXCLUDED — `0x63162c`'s jne reads ZF"
        );
        assert_eq!(
            water_floor(true, false, WATER_WALK_PITCH_FLOOR - eps, Some(SURFACE)),
            None,
            "aim past -37 deg and the liquid layers leave the mask: the dive"
        );
        // The arm has no upper bound.
        assert_eq!(
            water_floor(true, false, 1.5, Some(SURFACE)),
            Some(SURFACE),
            "the arm gates the nose-down half only"
        );
        // Swimming excludes it (`0x631617`), and so does not having the aura.
        assert_eq!(water_floor(true, true, 0.0, Some(SURFACE)), None);
        assert_eq!(water_floor(false, false, 0.0, Some(SURFACE)), None);
        assert_eq!(water_floor(true, false, 0.0, None), None);
    }

    /// Levitate's hover and water walking compose: the finalize probe's trace (`0x632d29`) is
    /// headed by the mask arm (`0x6320a0`), so it measures to the water and the body rests a yard
    /// over it, reached at the climb rate (`0x636fa1`) from below and stopped there from above.
    #[test]
    fn a_hovering_water_walker_floats_a_yard_over_the_waterline() {
        const SURFACE: f32 = 0.0;
        // Open water: nothing but the liquid plane can hold the body up.
        const OPEN: [(f32, f32); 2] = [(-3.0, -40.0), (3.0, -40.0)];
        let (first, rest, dropped) = world_from_profile(&OPEN)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let levitate = super::super::state::MoveModes {
                    water_walking: true,
                    hover: true,
                    ..Default::default()
                };
                let idle = |player: &mut Player, frames: usize| {
                    for _ in 0..frames {
                        step(
                            player,
                            &time,
                            &world,
                            false,
                            Vec3::ZERO,
                            7.0,
                            false,
                            false,
                            None,
                            Some(SURFACE),
                            AIR_NUDGE_SPEED,
                        );
                    }
                    player.pos.y
                };
                let mut player = standing(Player {
                    modes: levitate,
                    pos: Vec3::new(0.0, SURFACE, 0.0),
                    ..Default::default()
                });
                let first = idle(&mut player, 1);
                let rest = idle(&mut player, 60);
                let mut faller = Player {
                    modes: levitate,
                    pos: Vec3::new(0.0, SURFACE + 8.0, 0.0),
                    ..Default::default()
                };
                let dropped = idle(&mut faller, 240);
                (first, rest, dropped)
            })
            .unwrap();

        assert!(
            first > SURFACE && first - SURFACE < HOVER_HEIGHT * 0.5,
            "the rise off the waterline is rate-limited, not a pop: {first} after one frame"
        );
        assert!(
            (rest - (SURFACE + HOVER_HEIGHT)).abs() < 1.0e-3,
            "a hovering water-walker rests exactly {HOVER_HEIGHT} yd over the surface: {rest}"
        );
        assert!(
            (dropped - (SURFACE + HOVER_HEIGHT)).abs() < 1.0e-3,
            "a hovering water-walker dropped in from above stops on the hover line: {dropped}"
        );
    }

    /// A swim stroke runs the reference body through the free-move resolver (`0x634640`): no
    /// gravity, a dive stops on the lakebed and slides along it, and the probe under the feet
    /// finds the bed as floor.
    #[test]
    fn a_swimmer_dives_onto_the_lakebed_and_slides_along_it() {
        const BED: f32 = -3.0;
        const FLAT: [(f32, f32); 2] = [(-20.0, BED), (20.0, BED)];
        let (risen, dived, travelled, under) = world_from_profile(&FLAT)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let dt = 1.0 / 60.0;
                let mut riser = Player {
                    pos: Vec3::new(0.0, -2.0, 0.0),
                    ..Default::default()
                };
                for _ in 0..60 {
                    resolve_swim(&mut riser, &world, dt, Vec3::new(0.0, 2.0, 0.0));
                }
                let mut diver = Player {
                    pos: Vec3::new(-5.0, -1.0, 0.0),
                    ..Default::default()
                };
                for _ in 0..90 {
                    resolve_swim(&mut diver, &world, dt, Vec3::new(4.0, -4.0, 0.0));
                }
                let under = probe_down(&mut diver, &world, GROUND_PROBE).and_then(|(_, n)| n);
                (riser.pos.y, diver.pos.y, diver.pos.x, under)
            })
            .unwrap();
        assert!(
            (risen - 0.0).abs() < 0.05,
            "a stroke straight up rises at its speed, with no gravity: {risen}"
        );
        assert!(
            (dived - BED).abs() < 0.01,
            "the dive stops on the lakebed, not in it: {dived}"
        );
        assert!(
            travelled > 0.0,
            "after the bed stops the dive the stroke slides along it: x {travelled}"
        );
        assert!(
            under.is_some_and(|n| n[2] >= GROUND_COS),
            "the probe under the feet finds the bed as floor: {under:?}"
        );
    }

    /// A wader in liquid too shallow to swim is lifted onto the surface, which the reference's
    /// swept surface keeps a body on top of.
    #[test]
    fn water_walking_lifts_a_wader_out_of_the_water() {
        const SURFACE: f32 = 0.0;
        // A lakebed 1.4 yd under the surface: wading depth for a human (swim starts at ~1.52).
        const BED: [(f32, f32); 2] = [(-4.0, -1.4), (4.0, -1.4)];
        let (walker, levitator) = world_from_profile(&BED)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let run = |modes: super::super::state::MoveModes, frames: usize| {
                    let mut player = standing(Player {
                        modes,
                        pos: Vec3::new(0.0, -1.4, 0.0),
                        ..Default::default()
                    });
                    for _ in 0..frames {
                        step(
                            &mut player,
                            &time,
                            &world,
                            false,
                            Vec3::ZERO,
                            7.0,
                            false,
                            false,
                            None,
                            Some(SURFACE),
                            AIR_NUDGE_SPEED,
                        );
                    }
                    player.pos.y
                };
                let walker = run(
                    super::super::state::MoveModes {
                        water_walking: true,
                        ..Default::default()
                    },
                    30,
                );
                let levitator = run(
                    super::super::state::MoveModes {
                        water_walking: true,
                        hover: true,
                        ..Default::default()
                    },
                    60,
                );
                (walker, levitator)
            })
            .unwrap();
        assert!(
            (walker - SURFACE).abs() < 1.0e-3,
            "water walking must lift a wader onto the surface: {walker}"
        );
        assert!(
            (levitator - (SURFACE + HOVER_HEIGHT)).abs() < 1.0e-3,
            "…and Levitate's hover carries it the last yard: {levitator}"
        );
    }

    /// A water-walker walking off land keeps steering and stops when the keys go: over water the
    /// classify must see the plane, or every frame reads airborne and coasts on frozen momentum.
    #[test]
    fn a_water_walker_steers_and_stops_instead_of_coasting() {
        const SURFACE: f32 = 0.0;
        const SPEED: f32 = 7.0;
        // Land out to x = 0, flush with the water; open water beyond it, with no collider at all.
        const QUAY: [(f32, f32); 2] = [(-3.0, SURFACE), (0.0, SURFACE)];
        let (east, north, idle) = world_from_profile(&QUAY)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let mut player = standing(Player {
                    modes: super::super::state::MoveModes {
                        water_walking: true,
                        ..Default::default()
                    },
                    pos: Vec3::new(-1.0, SURFACE, 0.0),
                    ..Default::default()
                });
                let drive = |player: &mut Player, dir: Vec3, frames: usize| {
                    for _ in 0..frames {
                        step(
                            player,
                            &time,
                            &world,
                            dir != Vec3::ZERO,
                            dir,
                            SPEED,
                            false,
                            false,
                            None,
                            Some(SURFACE),
                            AIR_NUDGE_SPEED,
                        );
                    }
                    player.pos
                };
                let east = drive(&mut player, Vec3::X, 60);
                let north = drive(&mut player, Vec3::Z, 30);
                let idle = drive(&mut player, Vec3::ZERO, 30);
                (east, north, idle)
            })
            .unwrap();

        assert!(
            east.x > 1.0,
            "the walk onto the water must actually travel: {east:?}"
        );
        for (label, p) in [("east", east), ("north", north), ("idle", idle)] {
            assert!(
                (p.y - SURFACE).abs() < 1.0e-3,
                "the feet must stay on the liquid surface ({label}): {p:?}"
            );
        }
        assert!(
            north.z - east.z > 1.0,
            "a water-walker must steer: z {} -> {}",
            east.z,
            north.z
        );
        assert!(
            (north.x - east.x).abs() < 0.1,
            "the abandoned direction must stop advancing: x {} -> {} (the frozen air-nudge drift)",
            east.x,
            north.x
        );
        assert!(
            idle.distance(north) < 1.0e-3,
            "released keys must stop a water-walker dead: {north:?} -> {idle:?}"
        );
    }

    #[test]
    fn a_hovering_mover_refuses_the_jump_and_leaves_no_trace() {
        // Hover is the first test in `CMovement::Jump` (`0x7c6230`, at `0x7c623a`); the press with
        // hover off is the control.
        let flat: [(f32, f32); 2] = [(-3.0, 0.0), (3.0, 0.0)];
        let rows = world_from_profile(&flat)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                [true, false].map(|hover| {
                    let mut player = standing(Player {
                        modes: super::super::state::MoveModes {
                            hover,
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                    let out = step(
                        &mut player,
                        &time,
                        &world,
                        false,
                        Vec3::X,
                        0.0,
                        true,
                        false,
                        None,
                        None,
                        AIR_NUDGE_SPEED,
                    );
                    (out.jumped, player.launch_vz)
                })
            })
            .unwrap();
        let [(hover_jumped, hover_vy), (plain_jumped, plain_vy)] = rows;
        assert!(
            !hover_jumped && hover_vy == 0.0,
            "hover must refuse the jump silently: jumped {hover_jumped}, vel_y {hover_vy}"
        );
        assert!(
            plain_jumped && plain_vy > 0.0,
            "the hover-free control must take off: jumped {plain_jumped}, vel_y {plain_vy}"
        );
    }

    /// `Jump(0)` skips the hover test (`0x7c6236`), and its one caller is the hover grant
    /// (`0x61a62e`), so it launches the very body the keyboard cannot.
    #[test]
    fn the_wire_jump_launches_the_hovering_body_the_keyboard_cannot() {
        let flat: [(f32, f32); 2] = [(-3.0, 0.0), (3.0, 0.0)];
        let (keyboard, wire) = world_from_profile(&flat)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let press = |want_jump: bool, wire_jump: bool| {
                    let mut player = standing(Player {
                        modes: super::super::state::MoveModes {
                            hover: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                    let out = step(
                        &mut player,
                        &time,
                        &world,
                        false,
                        Vec3::X,
                        0.0,
                        want_jump,
                        wire_jump,
                        None,
                        None,
                        AIR_NUDGE_SPEED,
                    );
                    (out.jumped, player.launch_vz)
                };
                (press(true, false), press(false, true))
            })
            .unwrap();
        assert_eq!(
            keyboard,
            (false, 0.0),
            "`0x7c623a` still refuses Space while hovering"
        );
        assert_eq!(
            wire,
            (true, JUMP_SPEED),
            "`force = 0` skips that test and takes off on the land seed `0xc0fe93d8` (the launch \
             speed, not the post-gravity `vel_y`)"
        );
    }

    /// One step of `dt` and `n` steps of `dt/n` land on the same height, as the reference's closed
    /// form does.
    #[test]
    fn the_fall_step_is_frame_rate_independent() {
        let total = 0.5_f32;
        let drop = |steps: u32| {
            let dt = total / steps as f32;
            let (mut v, mut y) = (JUMP_SPEED, 0.0_f32);
            for _ in 0..steps {
                let (end, mean) = fall_step(v, dt, TERMINAL_VELOCITY);
                y += mean * dt;
                v = end;
            }
            y
        };
        let analytic = JUMP_SPEED * total - 0.5 * GRAVITY * total * total;
        for steps in [1_u32, 2, 8, 30, 120] {
            let got = drop(steps);
            assert!(
                (got - analytic).abs() < 1.0e-4,
                "{steps} steps must reproduce the closed form {analytic}, got {got}"
            );
        }
    }

    /// The jump apex is `v₀²/2g` = 1.640 yd at any frame rate.
    #[test]
    fn the_jump_apex_is_the_analytic_one_at_any_frame_rate() {
        let apex = JUMP_SPEED * JUMP_SPEED / (2.0 * GRAVITY);
        for fps in [30.0_f32, 60.0, 144.0] {
            let dt = 1.0 / fps;
            let (mut v, mut y, mut high) = (JUMP_SPEED, 0.0_f32, 0.0_f32);
            while v > -1.0 {
                let (end, mean) = fall_step(v, dt, TERMINAL_VELOCITY);
                y += mean * dt;
                high = high.max(y);
                v = end;
            }
            // The apex falls between frames: a step's worth of sampling, not drift.
            assert!(
                (high - apex).abs() < 0.5 * GRAVITY * dt * dt + 1.0e-4,
                "at {fps} fps the apex should be ~{apex}, got {high}"
            );
        }
    }

    /// A step reaching terminal partway is two regimes; below terminal the clamp changes nothing.
    #[test]
    fn the_terminal_clamp_is_exact_on_the_step_that_reaches_it() {
        let dt = 1.0 / 60.0;
        let (end, mean) = fall_step(0.0, dt, TERMINAL_VELOCITY);
        assert!((end - -GRAVITY * dt).abs() < 1.0e-6);
        assert!((mean - -0.5 * GRAVITY * dt).abs() < 1.0e-6);
        // Straddling terminal: reach it at `t_c`, coast the rest.
        let v0 = -TERMINAL_VELOCITY + 0.5 * GRAVITY * dt;
        let (end, mean) = fall_step(v0, dt, TERMINAL_VELOCITY);
        assert_eq!(end, -TERMINAL_VELOCITY, "the step ends at terminal");
        let t_c = (v0 + TERMINAL_VELOCITY) / GRAVITY;
        let want = (0.5 * (v0 - TERMINAL_VELOCITY) * t_c - TERMINAL_VELOCITY * (dt - t_c)) / dt;
        assert!(
            (mean - want).abs() < 1.0e-6,
            "piecewise, not a clamped mean"
        );
        let (end, mean) = fall_step(-TERMINAL_VELOCITY, dt, TERMINAL_VELOCITY);
        assert_eq!((end, mean), (-TERMINAL_VELOCITY, -TERMINAL_VELOCITY));
    }

    /// Every knockback apply plants FORWARD (`0x6179c0`, at `0x617a18`) whatever its speed, and air
    /// control opens only while the nibble is clear (`0x7c6afc`), so a vertical toss never steers.
    #[test]
    fn a_vertical_knockback_is_no_more_steerable_than_a_fast_one() {
        let flat: [(f32, f32); 2] = [(-3.0, 0.0), (3.0, 0.0)];
        const STRAIGHT_UP: Vec3 = Vec3::new(0.0, 12.0, 0.0);
        let horiz = world_from_profile(&flat)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let mut player = standing(Player::default());
                // Frame 1: the launch.
                let out = step(
                    &mut player,
                    &time,
                    &world,
                    false,
                    Vec3::ZERO,
                    0.0,
                    false,
                    false,
                    Some(STRAIGHT_UP),
                    None,
                    AIR_NUDGE_SPEED,
                );
                assert!(out.knocked && out.jumped, "the toss opened an arc");
                assert_eq!(player.horiz_vel, Vec3::ZERO, "and it is purely vertical");
                // Frames 2..6: airborne, with a movement key held.
                let mut nudged = false;
                for _ in 0..5 {
                    let out = step(
                        &mut player,
                        &time,
                        &world,
                        true,
                        Vec3::NEG_X,
                        7.0,
                        false,
                        false,
                        None,
                        None,
                        AIR_NUDGE_SPEED,
                    );
                    nudged |= out.air_nudged;
                }
                (player.horiz_vel, nudged)
            })
            .unwrap();
        assert_eq!(
            horiz,
            (Vec3::ZERO, false),
            "the planted nibble locks the arc: no nudge fires and the body does not drift, however \
             hard the key is held"
        );
    }

    /// The nudge is the live `min(walk, run)`: `0x7c5c20(1)` calls `0x7c4c90(1)`, whose walk
    /// override returns `min(+0x88, +0x8c)`.
    #[test]
    fn the_standstill_nudge_takes_the_speed_it_is_given() {
        let flat: [(f32, f32); 2] = [(-3.0, 0.0), (3.0, 0.0)];
        let steer = |nudge: f32| {
            world_from_profile(&flat)
                .world_mut()
                .run_system_once(move |world: benilla_world::collision::WorldCollision| {
                    let mut time = Time::default();
                    time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                    let mut player = standing(Player::default());
                    // A standing jump: the nibble is clear, so one steer is in hand.
                    step(
                        &mut player,
                        &time,
                        &world,
                        false,
                        Vec3::ZERO,
                        0.0,
                        true,
                        false,
                        None,
                        None,
                        nudge,
                    );
                    let out = step(
                        &mut player,
                        &time,
                        &world,
                        true,
                        Vec3::NEG_X,
                        7.0,
                        false,
                        false,
                        None,
                        None,
                        nudge,
                    );
                    // A second press finds the nibble set and changes nothing.
                    step(
                        &mut player,
                        &time,
                        &world,
                        true,
                        Vec3::NEG_Z,
                        7.0,
                        false,
                        false,
                        None,
                        None,
                        nudge,
                    );
                    (out.air_nudged, player.horiz_vel)
                })
                .unwrap()
        };
        let (fired, v) = steer(2.5);
        assert!(fired, "a standstill jump has one steer in hand");
        assert!(
            (v.length() - 2.5).abs() < 1.0e-4,
            "at the speed given: {v:?}"
        );
        assert!(v.x < 0.0, "and in the pressed direction: {v:?}");
        // A walk aura lowers the live speed.
        let (fired, v) = steer(1.0);
        assert!(fired);
        assert!(
            (v.length() - 1.0).abs() < 1.0e-4,
            "a slowed body steers slower — the constant is not the law: {v:?}"
        );
        assert!(
            v.z.abs() < 1.0e-4,
            "the second press must not steer again: {v:?}"
        );
    }

    /// The launch seeds both axes from the server, not the keys, and only ROOT refuses it: the
    /// reference's drain tests nothing else before applying one, and discards it under root with
    /// no apply and no ack (`0x615c71`).
    #[test]
    fn a_knockback_launch_overrides_the_keys_and_only_a_root_refuses_it() {
        let flat: [(f32, f32); 2] = [(-3.0, 0.0), (3.0, 0.0)];
        // Due east at 25 yd/s with 12 yd/s of lift, while the player holds "run west" at 7 yd/s.
        const PUSH: Vec3 = Vec3::new(25.0, 12.0, 0.0);
        let (free, rooted) = world_from_profile(&flat)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let knock = |rooted: bool| {
                    let mut player = standing(Player {
                        modes: super::super::state::MoveModes {
                            rooted,
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                    let out = step(
                        &mut player,
                        &time,
                        &world,
                        true,        // moving …
                        Vec3::NEG_X, // … the other way, at a run
                        7.0,
                        false,
                        false,
                        Some(PUSH),
                        None,
                        AIR_NUDGE_SPEED,
                    );
                    (out.jumped, out.knocked, player.launch_vz, player.horiz_vel)
                };
                (knock(false), knock(true))
            })
            .unwrap();

        let (jumped, knocked, vel_y, horiz) = free;
        assert!(
            jumped && knocked,
            "the launch opens an arc, and says which kind it was: {free:?}"
        );
        assert_eq!(
            vel_y, PUSH.y,
            "the vertical is the server's take-off speed, not JUMP_SPEED ({JUMP_SPEED}) — read off \
             `launch_vz`, because `vel_y` has already taken this frame's gravity step"
        );
        assert_eq!(
            horiz,
            Vec3::new(PUSH.x, 0.0, PUSH.z),
            "the horizontal is the server's too — the held key must not claw it back"
        );

        assert_eq!(
            rooted,
            (false, false, 0.0, Vec3::ZERO),
            "a rooted body is anchored: no launch, and `knocked` false so no ack goes out either"
        );
    }

    /// The wire's `zspeed` is down-positive: a rising knockback's is negative (`0x7c61f0` stores it
    /// in `CMovement+0xa0`, where a jump seeds `0xc0fe93d8` = −7.955547), and the ack echoes it.
    #[test]
    fn a_rising_knockback_carries_negative_wire_zspeed_and_positive_lift() {
        let launch = benilla_protocol::JumpInfo {
            zspeed: -12.0, // down-positive: negative is upward
            cos_angle: 1.0,
            sin_angle: 0.0,
            xy_speed: 25.0,
        };
        // The controller's resolve, verbatim (`player::control`).
        let bevy_launch = benilla_assets::coords::wow_to_bevy([
            launch.cos_angle * launch.xy_speed,
            launch.sin_angle * launch.xy_speed,
            -launch.zspeed,
        ]);
        assert_eq!(bevy_launch.y, 12.0, "a negative wire zspeed lifts the body");

        // Back out as `stream_self_movement` builds the tail, negating the +up `jump_zspeed`.
        let jump_zspeed = bevy_launch.y;
        assert_eq!(
            -jump_zspeed, launch.zspeed,
            "the echo must be bit-identical — the server matches it within 0.01 before relaying"
        );
        let back = benilla_assets::coords::bevy_to_wow(bevy_launch.with_y(0.0));
        assert_eq!(
            [back[0], back[1]],
            [
                launch.cos_angle * launch.xy_speed,
                launch.sin_angle * launch.xy_speed
            ],
            "world XY is absolute and survives WoW → Bevy → WoW"
        );
    }

    /// The waterline push-out stands in for the reference's swept surface, so like a sweep it
    /// catches a sinking body and lets a rising one through.
    #[test]
    fn the_waterline_catches_a_sinking_body_and_lets_a_launched_one_through() {
        const SURFACE: f32 = 0.0;
        const OPEN: [(f32, f32); 2] = [(-3.0, -40.0), (3.0, -40.0)];
        const UNDER: f32 = SURFACE - 0.5;
        let (launched, at_rest) = world_from_profile(&OPEN)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let one_step = |vel_y: f32| {
                    let mut player = standing(Player {
                        modes: super::super::state::MoveModes {
                            water_walking: true,
                            ..Default::default()
                        },
                        pos: Vec3::new(0.0, UNDER, 0.0),
                        vel_y,
                        ..Default::default()
                    });
                    step(
                        &mut player,
                        &time,
                        &world,
                        false,
                        Vec3::ZERO,
                        0.0,
                        false,
                        false,
                        None,
                        Some(SURFACE),
                        AIR_NUDGE_SPEED,
                    );
                    (player.pos.y, player.vel_y)
                };
                // The seed a `SetHover(true)` picks while SWIMMING (`0x7c6261` → `0xc1118c48`).
                (one_step(9.096_748), one_step(0.0))
            })
            .unwrap();

        let (up_y, up_vy) = launched;
        assert!(
            up_y > UNDER && up_y < SURFACE,
            "the launch keeps rising under its own seed, un-snapped: {up_y}"
        );
        assert!(
            up_vy > 0.0,
            "and keeps its velocity — a clamp to the surface would zero it: {up_vy}"
        );

        let (rest_y, rest_vy) = at_rest;
        assert!(
            (rest_y - SURFACE).abs() < 1.0e-3,
            "a body at rest under the surface is still lifted onto it: {rest_y}"
        );
        assert_eq!(rest_vy, 0.0, "and the floor takes its velocity");
    }

    /// A hovering water-walker holds the hover line walking and standing: the snap must see the
    /// water plane, or it takes the no-floor leg every frame and the climb fights it.
    #[test]
    fn a_levitating_walker_holds_its_line_over_water_moving_or_still() {
        const SURFACE: f32 = 0.0;
        const OPEN: [(f32, f32); 2] = [(-400.0, -40.0), (400.0, -40.0)];
        let (first_rise, settled, walk_low, walk_end, stopped) = world_from_profile(&OPEN)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut time = Time::default();
                time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                let mut player = standing(Player {
                    modes: super::super::state::MoveModes {
                        water_walking: true,
                        hover: true,
                        ..Default::default()
                    },
                    pos: Vec3::new(0.0, SURFACE, 0.0),
                    ..Default::default()
                });
                let run = |player: &mut Player, moving: bool, n: usize| {
                    let mut low = f32::INFINITY;
                    for _ in 0..n {
                        step(
                            player,
                            &time,
                            &world,
                            moving,
                            if moving { Vec3::X } else { Vec3::ZERO },
                            7.0,
                            false,
                            false,
                            None,
                            Some(SURFACE),
                            AIR_NUDGE_SPEED,
                        );
                        low = low.min(player.pos.y);
                    }
                    low
                };
                run(&mut player, false, 2);
                let first_rise = player.pos.y;
                run(&mut player, false, 88);
                let settled = player.pos.y;
                let walk_low = run(&mut player, true, 90);
                let walk_end = player.pos.y;
                run(&mut player, false, 60);
                (first_rise, settled, walk_low, walk_end, player.pos.y)
            })
            .unwrap();

        let line = SURFACE + HOVER_HEIGHT;
        assert!(
            (first_rise - 2.0 * HOVER_CLIMB_RATE / 60.0).abs() < 1.0e-5,
            "two frames of climb are exactly two frames of the rate, with nothing pulling back \
             against them: {first_rise}"
        );
        assert!(
            (settled - line).abs() < 1.0e-4,
            "an idle Levitator rests on the hover line: {settled}"
        );
        assert!(
            (walk_low - line).abs() < 1.0e-4,
            "and does not sag a millimetre while walking — lowest was {walk_low}, want {line}"
        );
        assert!(
            (walk_end - line).abs() < 1.0e-4,
            "still on the line after 90 walking frames: {walk_end}"
        );
        assert!(
            (stopped - line).abs() < 1.0e-4,
            "and stopping is not a rise, because nothing was lost: {stopped}"
        );
    }

    /// A flat floor at Bevy y = 0 over x ∈ [−20, 20] whose western half is off the resident grid:
    /// Bevy x < 0 is WoW y > 0, tile column 31, so the world's edge runs along Bevy x = 0. The
    /// body's rows (Bevy z ∈ [−3, 3], WoW x near 0) are tile rows 31 and 32, both resident.
    fn world_with_edge(residency: benilla_world::terrain_stream::TerrainResidency) -> App {
        let mut app = world_from_profile(&[(-20.0, 0.0), (20.0, 0.0)]);
        app.insert_resource(residency);
        app
    }

    fn east_half() -> benilla_world::terrain_stream::TerrainResidency {
        benilla_world::terrain_stream::TerrainResidency::with_tiles([(32, 31), (32, 32)])
    }

    /// One 60 fps frame of [`step`] with the keys along `dir` (zero for none) and `jump` held.
    fn frame(
        world: &benilla_world::collision::WorldCollision,
        player: &mut Player,
        dir: Vec3,
        jump: bool,
    ) -> Outcome {
        let mut time = Time::default();
        time.advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
        step(
            player,
            &time,
            world,
            dir != Vec3::ZERO,
            dir,
            7.0,
            jump,
            false,
            None,
            None,
            AIR_NUDGE_SPEED,
        )
    }

    /// Walking at the edge stops short of it, as at a wall, and walking back away is free: the
    /// walk box reaches `r + tan 50°·H + dist` ahead (`0x633c97`).
    #[test]
    fn the_worlds_edge_stops_a_walk_like_a_wall_and_lets_it_back() {
        let (stopped, gated, back) = world_with_edge(east_half())
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut player = standing(Player {
                    pos: Vec3::new(5.0, 0.0, -1.0),
                    ..Default::default()
                });
                let mut gated = 0;
                for _ in 0..120 {
                    let out = frame(&world, &mut player, Vec3::NEG_X, false);
                    if out.gated {
                        gated += 1;
                        assert!(
                            out.grounded,
                            "a walk the gate holds stays a walk, no FALLING"
                        );
                    }
                }
                let stopped = player.pos;
                for _ in 0..30 {
                    assert!(!frame(&world, &mut player, Vec3::X, false).gated);
                }
                (stopped, gated, player.pos.x - stopped.x)
            })
            .unwrap();
        assert!(
            stopped.x > 1.5 && stopped.x < 1.8,
            "the body stops a step allowance short of the edge at x = 0: {stopped:?}"
        );
        assert!(stopped.y.abs() < 1e-3, "on the floor: {stopped:?}");
        assert!(
            gated > 90,
            "the gate held the rest of the walk: {gated} frames"
        );
        assert!(
            back > 3.0,
            "walking away is not gated: {back} yd in half a second"
        );
    }

    /// A jump at the edge hangs in the air with FALLING kept, its speed unspent, once the fall box
    /// reaches the edge.
    #[test]
    fn a_jump_at_the_worlds_edge_hangs_in_the_air() {
        let (hung, vel_y, hung_frames) = world_with_edge(east_half())
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut player = standing(Player {
                    pos: Vec3::new(2.5, 0.0, -1.0),
                    ..Default::default()
                });
                // Settle onto the floor, then take off running west.
                frame(&world, &mut player, Vec3::ZERO, false);
                assert!(frame(&world, &mut player, Vec3::NEG_X, true).jumped);
                let mut hung_frames = 0;
                let mut last: Option<(Vec3, f32)> = None;
                for _ in 0..120 {
                    let out = frame(&world, &mut player, Vec3::NEG_X, false);
                    if out.gated {
                        assert!(!out.grounded, "the hang keeps FALLING");
                        if let Some((pos, vy)) = last {
                            assert_eq!(pos, player.pos, "a hung body does not move");
                            assert_eq!(vy, player.vel_y, "nor does its fall speed change");
                        }
                        last = Some((player.pos, player.vel_y));
                        hung_frames += 1;
                    }
                }
                (player.pos, player.vel_y, hung_frames)
            })
            .unwrap();
        assert!(hung_frames > 60, "the jump hung: {hung_frames} frames");
        assert!(hung.x > 0.0, "short of the edge: {hung:?}");
        assert!(hung.y > 0.5, "in the air: {hung:?}");
        assert!(
            vel_y != 0.0,
            "the arc's speed is kept for when it may go on: {vel_y}"
        );
    }

    /// A body put down over a tile the WDT does not author, as a GM teleport past the edge does,
    /// hangs where it was put, FALLING; a one-object map tests no terrain and lets it fall.
    #[test]
    fn a_body_off_the_resident_grid_hangs_and_a_one_object_map_lets_it_fall() {
        let drop = |residency| {
            world_with_edge(residency)
                .world_mut()
                .run_system_once(|world: benilla_world::collision::WorldCollision| {
                    let mut player = Player {
                        pos: Vec3::new(-10.0, 50.0, -1.0),
                        ..Default::default()
                    };
                    let mut falling = true;
                    for _ in 0..60 {
                        falling &= !frame(&world, &mut player, Vec3::ZERO, false).grounded;
                    }
                    (player.pos.y, falling)
                })
                .unwrap()
        };
        let (y, falling) = drop(east_half());
        assert_eq!(y, 50.0, "the body hangs where it was put");
        assert!(falling, "with FALLING on, as the teleport's restarted fall");
        let (y, _) = drop(benilla_world::terrain_stream::TerrainResidency::one_object());
        assert!(y < 45.0, "a one-object map gates nothing: {y}");
    }

    /// The air nudge is a command ahead of the substep loop (`0x7c6afc`): pressed during a hang it
    /// takes effect at once, and once only.
    #[test]
    fn an_air_nudge_pressed_in_a_hang_takes_effect_at_once() {
        let (first, second, vel) = world_with_edge(east_half())
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut player = Player {
                    pos: Vec3::new(-10.0, 50.0, -1.0),
                    ..Default::default()
                };
                // Put down off the grid: a step-off with no keys, then the hang.
                assert!(frame(&world, &mut player, Vec3::ZERO, false).gated);
                assert!(frame(&world, &mut player, Vec3::ZERO, false).gated);
                let first = frame(&world, &mut player, Vec3::Z, false);
                assert!(first.gated, "still hung");
                let second = frame(&world, &mut player, Vec3::Z, false).air_nudged;
                (first.air_nudged, second, player.horiz_vel)
            })
            .unwrap();
        assert!(first, "the nudge fired in the hang");
        assert!(!second, "and seeded the nibble, so it does not fire again");
        assert!(
            (vel - Vec3::Z * AIR_NUDGE_SPEED).length() < 1e-5,
            "the body carries the nudge's velocity: {vel:?}"
        );
    }
}

#[cfg(test)]
mod reference_state {
    //! The reference body's state across frames and paths: a step-off keeps the walk's speed and
    //! heading, and a root caught mid-air ends the fall until it is released.
    use super::tests::{frame_for_tests, standing_for_tests, world_for_tests};
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn a_step_off_a_ledge_keeps_the_walks_speed_and_heading() {
        // A floor ending at x = 0.5 over a 5 yd drop: walking +X at 7 yd/s off its edge falls
        // forward at the walk's speed, not straight down (the fall the walk resolver starts
        // mid-frame keeps the current speed and direction, `0x7c61f0`).
        const LEDGE: [(f32, f32); 4] = [(-3.0, 0.0), (0.5, 0.0), (0.5, -5.0), (40.0, -5.0)];
        let (fell, speed, x) = world_for_tests(&LEDGE)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut player = standing_for_tests(Player {
                    pos: Vec3::new(-1.0, 0.0, 0.0),
                    ..Default::default()
                });
                let mut fell = None;
                for i in 0..60 {
                    let out = frame_for_tests(&world, &mut player, Vec3::X, false);
                    if !out.grounded && fell.is_none() {
                        fell = Some(i);
                    }
                    if fell.is_some_and(|f| i == f + 3) {
                        return (fell, player.horiz_vel, player.pos.x);
                    }
                }
                (fell, player.horiz_vel, player.pos.x)
            })
            .unwrap();
        assert!(fell.is_some(), "the walk off the edge falls");
        assert!(
            (speed - Vec3::X * 7.0).length() < 0.05,
            "three frames into the fall it still flies the walk's 7 yd/s along +X: {speed:?}"
        );
        assert!(x > 0.5, "past the edge: x {x}");
    }

    #[test]
    fn a_root_caught_mid_air_hangs_then_falls_when_released() {
        // `SetRoot` ends the fall (`0x7c6290`) and `ClearRoot` starts one (`0x7c61c0`): rooted at
        // the top of a jump the body hangs, released it lands on the floor.
        const FLAT: [(f32, f32); 2] = [(-10.0, 0.0), (10.0, 0.0)];
        let (hung, landed) = world_for_tests(&FLAT)
            .world_mut()
            .run_system_once(|world: benilla_world::collision::WorldCollision| {
                let mut player = standing_for_tests(Player::default());
                frame_for_tests(&world, &mut player, Vec3::ZERO, true);
                for _ in 0..15 {
                    frame_for_tests(&world, &mut player, Vec3::ZERO, false);
                }
                player.modes.rooted = true;
                for _ in 0..30 {
                    frame_for_tests(&world, &mut player, Vec3::ZERO, false);
                }
                let hung = player.pos.y;
                player.modes.rooted = false;
                for _ in 0..90 {
                    frame_for_tests(&world, &mut player, Vec3::ZERO, false);
                }
                (hung, player.pos.y)
            })
            .unwrap();
        assert!(hung > 1.0, "the rooted body hangs in the air: {hung}");
        assert!(
            landed.abs() < 1e-3,
            "released, it falls back to the floor: {landed}"
        );
    }
}
