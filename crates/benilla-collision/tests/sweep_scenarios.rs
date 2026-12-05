//! The earliest-contact sweep (`0x632ba0`) on hand-built facets: the box-over-pyramid volume
//! against a floor, a wall, a slope, a crease and a backfacing wall. WoW axes, z up; the volume
//! stands at its feet with half-width R and height H.

use benilla_collision::resolve_clip::{earliest_contact, HitRecord, TraceWorld, PRISM_FACE_TABLE};
use benilla_collision::resolve_state::MaskSelectInput;
use benilla_collision::resolve_toolkit::{plane_from_points, Aabb, Plane};

const R: f32 = 0.3;
const H: f32 = 2.0;

/// A facet wound so its normal is `(b − a) × (c − a)`, as the world query lists it.
fn facet(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> HitRecord {
    let p = plane_from_points(&a, &b, &c);
    HitRecord {
        normal: p.n,
        d: p.d,
        basis: [a, b, c],
    }
}

/// A quad `a b c d` as two facets.
fn quad(a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]) -> [HitRecord; 2] {
    [facet(a, b, c), facet(a, c, d)]
}

struct Sweep {
    t: f32,
    count: u32,
    hit: u32,
    faces: Vec<Plane>,
}

/// Sweep the volume standing at `pos` along the unit `dir` for `dist` against `facets`.
fn sweep(facets: &[HitRecord], pos: [f32; 3], dir: [f32; 3], dist: f32) -> Sweep {
    let mut world = TraceWorld {
        // An empty cached box: the gather always "queries", and the list is the one given.
        cache_box: Aabb::default(),
        solid: facets.to_vec(),
        liquid: Vec::new(),
        trace_ok: true,
    };
    let mask = MaskSelectInput {
        flags: 0,
        pitch: 0.0,
        pred: true,
        unit_flag1: false,
        unit_flag2: false,
    };
    let mut manifold = [Plane::default(); benilla_collision::resolve_clip::MANIFOLD_PLANES];
    let (mut count, mut t, mut hit) = (0u32, 0.0f32, 0u32);
    let ok = earliest_contact(
        &pos,
        R,
        H,
        0,
        false,
        &dir,
        dist,
        &mask,
        facets,
        &mut world,
        &PRISM_FACE_TABLE,
        &mut manifold,
        &mut count,
        &mut t,
        &mut hit,
    );
    assert!(ok, "the sweep must not fail");
    Sweep {
        t,
        count,
        hit,
        faces: manifold[..count as usize].to_vec(),
    }
}

fn floor(z: f32) -> [HitRecord; 2] {
    quad(
        [-10.0, -10.0, z],
        [10.0, -10.0, z],
        [10.0, 10.0, z],
        [-10.0, 10.0, z],
    )
}

#[test]
fn a_drop_onto_a_floor_stops_with_the_apex_on_it() {
    // The pyramid's apex is the feet: 1 yd above the floor, a 3 yd drop travels exactly 1.
    let s = sweep(&floor(0.0), [0.0, 0.0, 1.0], [0.0, 0.0, -1.0], 3.0);
    assert!((s.t - 1.0).abs() < 1e-4, "travel {}", s.t);
    assert!(s.hit < 2, "a floor facet is the hit: {}", s.hit);
    // Every bevel leads a straight drop and meets the floor at the apex together.
    assert_eq!(s.count, 4, "the four bevels touch together: {:?}", s.count);
}

#[test]
fn a_walk_into_a_wall_stops_at_the_box_face() {
    // A wall at x = 1 facing −x: the box face x + R reaches it after 1 − R.
    let wall = quad(
        [1.0, 10.0, -1.0],
        [1.0, -10.0, -1.0],
        [1.0, -10.0, 5.0],
        [1.0, 10.0, 5.0],
    );
    assert!(wall[0].normal[0] < -0.99, "the wall faces the mover");
    let s = sweep(&wall, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 3.0);
    assert!((s.t - (1.0 - R)).abs() < 1e-4, "travel {}", s.t);
    assert!(
        s.faces.iter().any(|p| p.n[0] > 0.99),
        "the box's +x face is a contact: {:?}",
        s.faces.iter().map(|p| p.n).collect::<Vec<_>>()
    );
}

#[test]
fn a_wall_facing_away_is_passed_through() {
    // The same wall wound the other way faces along the motion and is not a contact (`0x632700`).
    let wall = quad(
        [1.0, -10.0, -1.0],
        [1.0, 10.0, -1.0],
        [1.0, 10.0, 5.0],
        [1.0, -10.0, 5.0],
    );
    let s = sweep(&wall, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 3.0);
    assert_eq!(s.count, 0, "no contact");
    assert!(
        (s.t - 3.0).abs() < 1e-6,
        "the whole sweep is travelled: {}",
        s.t
    );
}

#[test]
fn a_box_corner_catches_a_wall_the_pyramid_misses() {
    // A wall low enough to sit under the box's waist only: from 0 to 0.3 yd at x = 1. The box's
    // waist is at R·1.849 = 0.555 above the feet, so the bevel, not the box face, meets it, later.
    let low = quad(
        [1.0, 10.0, -1.0],
        [1.0, -10.0, -1.0],
        [1.0, -10.0, 0.3],
        [1.0, 10.0, 0.3],
    );
    let s = sweep(&low, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 3.0);
    // The bevel's x reach at height 0.3 is 0.3 / 1.849 = 0.162: travel 1 − 0.162.
    let expect = 1.0 - 0.3 / 1.849_399;
    assert!(
        (s.t - expect).abs() < 1e-3,
        "travel {} (want {expect})",
        s.t
    );
    assert!(
        s.faces.iter().all(|p| p.n[2] < -0.4),
        "only a bevel touches: {:?}",
        s.faces.iter().map(|p| p.n).collect::<Vec<_>>()
    );
}

#[test]
fn a_crease_holds_the_box_on_both_of_its_facets() {
    // Two walls meeting at x = 1 in a notch opening toward −x, at ±45°: the box's leading edge
    // reaches both at once, and two of its faces touch within the 1/720 band.
    let mut facets = Vec::new();
    // Facet A from the crease line (1, 0) back to (0, 1); facet B mirrored to (0, −1).
    facets.extend(quad(
        [0.0, 1.0, -1.0],
        [1.0, 0.0, -1.0],
        [1.0, 0.0, 5.0],
        [0.0, 1.0, 5.0],
    ));
    facets.extend(quad(
        [1.0, 0.0, -1.0],
        [0.0, -1.0, -1.0],
        [0.0, -1.0, 5.0],
        [1.0, 0.0, 5.0],
    ));
    for f in &facets {
        assert!(
            f.normal[0] < 0.0,
            "both facets face the mover: {:?}",
            f.normal
        );
    }
    let s = sweep(&facets, [-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], 3.0);
    // The box's front corners (x + R, ±R) touch the facets |y| = 1 − x when x + R = 1 − R.
    let expect = 2.0 - 2.0 * R;
    assert!(
        (s.t - expect).abs() < 1e-3,
        "travel {} (want {expect})",
        s.t
    );
    assert!(s.count >= 2, "the box is pinned by two faces: {}", s.count);
}

#[test]
fn a_slope_under_the_bevel_meets_the_apex_first() {
    // A 30° ramp rising along +x is shallower than the 61.6° bevels: a drop meets it with the
    // apex, so the travel is the height above the ramp under the feet.
    let tan30 = 30f32.to_radians().tan();
    let ramp = quad(
        [-10.0, -10.0, -10.0 * tan30],
        [10.0, -10.0, 10.0 * tan30],
        [10.0, 10.0, 10.0 * tan30],
        [-10.0, 10.0, -10.0 * tan30],
    );
    let s = sweep(&ramp, [0.0, 0.0, 1.0], [0.0, 0.0, -1.0], 3.0);
    assert!((s.t - 1.0).abs() < 1e-3, "travel {}", s.t);
}
