//! The assembled resolution layer ([`benilla_collision::assemble::resolve`]) on hand-built worlds:
//! walking on a floor, into a wall and off a ledge, a fall onto a floor, and a running jump into a
//! steep crease, where the stall rules end the fall on the facets (`0x7c6290`). WoW axes, z up.

use benilla_collision::assemble::{resolve, Body, Resolution, World};
use benilla_collision::gravity_fall::{fall_displacement_ms_transport, Cm};
use benilla_collision::resolve_clip::HitRecord;
use benilla_collision::resolve_integrator::IntegState;
use benilla_collision::resolve_toolkit::plane_from_points;

/// The reference's jump velocity `+0xa0` (`0x7c6230`: −7.9555473 yd/s, up is negative).
const JUMP_VEL: f32 = -7.955_547_3;
/// The land and slow-fall terminal speeds.
const TERMINAL_LAND: f32 = 60.148;
const TERMINAL_SWIM: f32 = 7.0;
/// One frame at 50 fps, the reference's own milliseconds.
const FRAME_MS: i32 = 20;
/// Run speed, yd/s.
const RUN: f32 = 7.0;

fn facet(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> HitRecord {
    let p = plane_from_points(&a, &b, &c);
    HitRecord {
        normal: p.n,
        d: p.d,
        basis: [a, b, c],
    }
}

fn quad(a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]) -> [HitRecord; 2] {
    [facet(a, b, c), facet(a, c, d)]
}

/// A fixed set of facets; a query returns those whose bounding box meets the query box.
struct Fixed(Vec<HitRecord>);

impl World for Fixed {
    fn query(
        &mut self,
        _gate: ([f32; 3], [f32; 3]),
        min: [f32; 3],
        max: [f32; 3],
        out: &mut Vec<HitRecord>,
    ) -> bool {
        out.clear();
        for r in &self.0 {
            let lo = |k: usize| r.basis.iter().map(|v| v[k]).fold(f32::INFINITY, f32::min);
            let hi = |k: usize| {
                r.basis
                    .iter()
                    .map(|v| v[k])
                    .fold(f32::NEG_INFINITY, f32::max)
            };
            if (0..3).all(|k| lo(k) <= max[k] && hi(k) >= min[k]) {
                out.push(*r);
            }
        }
        true
    }
}

/// `0x7c6140`: the drop still due over the next `ms` of the fall.
fn fall_drop(st: &IntegState, ms: i32) -> f32 {
    let t = st.f78.wrapping_add(ms) as u32;
    let cm = Cm {
        flags: st.flags,
        fall_time_ms: t,
        fall_vel: st.fa0,
        field_18: st.pos[2],
        field_7c: st.f7c,
        terminal_land: TERMINAL_LAND,
        terminal_swim: TERMINAL_SWIM,
    };
    fall_displacement_ms_transport(&cm, t, st.pos[2]) as f32
}

/// A human's body: half-width 0.3889 (width 0.7778 × scale 1 / 2), height 2.0278, step height 1.
fn body_at(pos: [f32; 3]) -> Body {
    Body {
        st: IntegState {
            pos,
            flags: 0x1, // forward
            radius: 0.388_888_9,
            vmax_land: TERMINAL_LAND,
            vmax_swim: TERMINAL_SWIM,
            ..Default::default()
        },
        height: 2.027_777_7,
        floor: pos[2],
        step_height: 1.0,
        player_driven: true,
        hover_rise: 7.0,
        support_pt: [0.0, 0.0, 1.0],
    }
}

/// Run `frames` frames forward along +x at the run speed, the way the mover drives the layer: each
/// frame resolves that frame's displacement, horizontal while walking; returns the last frame's
/// resolution and every frame's feet.
fn run(world: &mut Fixed, body: &mut Body, frames: usize) -> (Resolution, Vec<[f32; 3]>) {
    let mut facets = Vec::new();
    let mut trail = Vec::new();
    let mut last = Resolution::default();
    for _ in 0..frames {
        let step = RUN * FRAME_MS as f32 / 1000.0;
        last = resolve(
            body,
            [step, 0.0, 0.0],
            FRAME_MS,
            &mut facets,
            world,
            fall_drop,
        );
        trail.push(body.st.pos);
    }
    (last, trail)
}

fn floor(z: f32, x0: f32, x1: f32) -> [HitRecord; 2] {
    quad([x0, -10.0, z], [x1, -10.0, z], [x1, 10.0, z], [x0, 10.0, z])
}

#[test]
fn a_walk_on_a_floor_moves_at_the_run_speed_and_stays_on_it() {
    let mut world = Fixed(floor(0.0, -20.0, 20.0).to_vec());
    let mut body = body_at([0.0, 0.0, 0.0]);
    let (r, trail) = run(&mut world, &mut body, 50);
    let end = trail.last().unwrap();
    assert!((end[0] - 7.0).abs() < 0.01, "one second at 7 yd/s: {end:?}");
    assert!(end[2].abs() < 1e-4, "on the floor: {end:?}");
    assert_eq!(body.st.flags & 0x2000, 0, "never falling");
    assert!(!r.gated && r.cache_misses == 0, "{r:?}");
}

#[test]
fn a_walk_into_a_wall_stops_at_the_box_face() {
    let mut facets = floor(0.0, -20.0, 20.0).to_vec();
    facets.extend(quad(
        [3.0, 10.0, -1.0],
        [3.0, -10.0, -1.0],
        [3.0, -10.0, 5.0],
        [3.0, 10.0, 5.0],
    ));
    let mut world = Fixed(facets);
    let mut body = body_at([0.0, 0.0, 0.0]);
    let (_, trail) = run(&mut world, &mut body, 50);
    let end = trail.last().unwrap();
    assert!(
        (end[0] - (3.0 - body.st.radius)).abs() < 0.01,
        "stopped by the wall at 3 − r: {end:?}"
    );
    assert!(end[2].abs() < 1e-4, "still on the floor: {end:?}");
}

#[test]
fn a_walk_off_a_ledge_starts_a_fall_and_lands_below() {
    // A floor ending at x = 2, and a lower one 3 yd down from x = 2 on.
    let mut facets = floor(0.0, -20.0, 2.0).to_vec();
    facets.extend(floor(-3.0, 2.0, 30.0));
    let mut world = Fixed(facets);
    let mut body = body_at([0.0, 0.0, 0.0]);
    let mut facets_buf = Vec::new();
    let (mut fell, mut landed) = (false, false);
    for _ in 0..100 {
        let step = RUN * FRAME_MS as f32 / 1000.0;
        // While falling, the horizontal part rides the locked speed; the mover passes the frame's
        // horizontal displacement either way.
        let r = resolve(
            &mut body,
            [step, 0.0, 0.0],
            FRAME_MS,
            &mut facets_buf,
            &mut world,
            fall_drop,
        );
        fell |= r.started_fall;
        landed |= r.landed;
    }
    assert!(fell, "walking off the edge starts a fall");
    assert!(landed, "the fall ends on the lower floor");
    assert!(
        (body.st.pos[2] + 3.0).abs() < 1e-3,
        "on the lower floor: {:?}",
        body.st.pos
    );
    assert_eq!(body.st.flags & 0x2000, 0);
}

#[test]
fn a_standing_jump_rises_to_the_reference_apex_and_lands() {
    let mut world = Fixed(floor(0.0, -20.0, 20.0).to_vec());
    let mut body = body_at([0.0, 0.0, 0.0]);
    body.st.flags = 0x2000;
    body.st.fa0 = JUMP_VEL;
    body.st.f7c = 0.0;
    body.st.f78 = 0;
    let mut facets = Vec::new();
    let mut top = 0.0f32;
    let mut landed_at = None;
    for i in 0..100 {
        let r = resolve(
            &mut body,
            [0.0, 0.0, 0.0],
            FRAME_MS,
            &mut facets,
            &mut world,
            fall_drop,
        );
        top = top.max(body.st.pos[2]);
        if r.landed && landed_at.is_none() {
            landed_at = Some(i);
        }
    }
    // v²/2g with g = 19.291105: 7.9555² / 38.58 = 1.6404.
    assert!((top - 1.640).abs() < 0.03, "apex {top}");
    assert!(landed_at.is_some(), "the jump lands");
    assert!(
        body.st.pos[2].abs() < 1e-3,
        "back on the floor: {:?}",
        body.st.pos
    );
}

#[test]
fn a_walk_with_no_ground_in_the_reference_box_starts_its_fall_without_the_settle_drop() {
    // A floor 2 yd below a body that is not falling: the reference's swept box reaches
    // k + 1.19·dist ≈ 1.17 yd under the feet and holds no facet, so the walk starts a fall at once
    // (`0x6367d4`) and the fall step moves by gravity alone. The layer's widened gather does hold
    // the floor; walking over it would settle by the whole reach (0.287 yd) first. Matched frame
    // by frame against the stock exe's `0x634040` over the Darkshore chest rock's facets.
    let mut world = Fixed(floor(0.0, -20.0, 20.0).to_vec());
    let mut body = body_at([0.0, 0.0, 2.0]);
    body.st.f7c = 2.0;
    let (r, trail) = run(&mut world, &mut body, 1);
    let z = trail[0][2];
    assert!(
        r.started_fall || body.st.flags & 0x2000 != 0,
        "falling: {r:?}"
    );
    assert!(
        z < 2.0 && z > 1.99,
        "one gravity step from rest, not the settle reach: z = {z}"
    );
}
