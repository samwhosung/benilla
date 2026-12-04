//! The reference mover's world query, `QueryWorldTriangles` (`0x6721b0`,
//! benilla-re `systems/terrain/collide.md#world-triangle-query`), over the body's colliders: the
//! facet list [`benilla_collision`]'s sweeps read, in WoW axes (z up).
//!
//! The reference gathers every facet of the terrain chunks, map objects and doodads in a box whose
//! vertices do not all lie outside one side of it, each side widened by a small epsilon (the AND of
//! the vertices' outcodes, `0x6ab036`), and lists its plane `n = (v1 − v0) × (v2 − v0)`, normalised,
//! `d = −n·v0`. Here the facets come from the avian trimeshes the body collides with (terrain
//! tiles with their impassable-chunk fences, WMO walking faces, doodad and object hulls), through
//! each trimesh's own triangle tree, then the same outcode test and the reference's plane helper
//! (`0x637480`). Bevy's axes map to WoW's by a signed swap ([`benilla_assets::coords`]), exact in
//! floats and of determinant +1, so a facet keeps its authored winding and its coordinates.
//!
//! Deviation: the list's order is the colliders' and their trees', not the reference's terrain,
//! map object, doodad order; the sweep takes the later record on an exact distance tie
//! (`0x6327e2`), so only such ties can tell the two apart. A placed collider's vertices are its
//! local ones moved by its pose in f32, where the reference reads world-space vertices.

use avian3d::prelude::*;
use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_collision::resolve_clip::HitRecord;
use benilla_collision::resolve_toolkit::plane_from_points;
use bevy::prelude::*;

use super::{one_sided, WorldCollision};

/// The outcode epsilon, `0x3c9f49f4` (`0x6aaf7c`): a vertex is outside a side of the box only when
/// it lies more than this beyond it.
const OUTCODE_EPS: f32 = f32::from_bits(0x3c9f_49f4);

/// The facet list of one query: the records the sweeps read, and the collider each came from, the
/// reference's owner id (`+0x18`), which names a transport or a ground object.
#[derive(Default, Clone)]
pub struct Facets {
    pub records: Vec<HitRecord>,
    pub owners: Vec<Entity>,
}

impl Facets {
    pub fn clear(&mut self) {
        self.records.clear();
        self.owners.clear();
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// The six outcode bits of `v` against the box `min..max`: per axis, below `min − ε` and above
/// `max + ε`, the sign bits of `v − min + ε` and `max − v + ε` as stored floats.
fn outcode(v: [f32; 3], min: [f32; 3], max: [f32; 3]) -> u8 {
    let mut code = 0;
    for k in 0..3 {
        let lo = ((f64::from(v[k]) - f64::from(min[k])) + f64::from(OUTCODE_EPS)) as f32;
        let hi = ((f64::from(max[k]) - f64::from(v[k])) + f64::from(OUTCODE_EPS)) as f32;
        if lo.is_sign_negative() {
            code |= 1 << (2 * k);
        }
        if hi.is_sign_negative() {
            code |= 2 << (2 * k);
        }
    }
    code
}

impl WorldCollision<'_, '_> {
    /// `QueryWorldTriangles` (`0x6721b0`) over the WoW-space box `min..max` with the class word
    /// `mask`: empties `out` and fills it with the body's facets in the box. Returns false, the
    /// reference's 0, when the gather cannot complete because the world under the box is not loaded
    /// ([`Self::gather_ready`]); `out` is then empty.
    pub fn query_facets(&self, min: [f32; 3], max: [f32; 3], mask: u32, out: &mut Facets) -> bool {
        out.clear();
        if !self.gather_ready(min, max, mask) {
            return false;
        }
        let (a, b) = (wow_to_bevy(min), wow_to_bevy(max));
        let pad = Vec3::splat(OUTCODE_EPS);
        let bevy_box = ColliderAabb {
            min: a.min(b) - pad,
            max: a.max(b) + pad,
        };
        let filter = self.mover_filter();
        for entity in self.ms.spatial_query.aabb_intersections_with_aabb(bevy_box) {
            let Ok((collider, pos, rot, layers)) = self.ms.colliders.get(entity) else {
                continue;
            };
            if !filter.test(entity, layers.copied().unwrap_or_default()) {
                continue;
            }
            let Some(trimesh) = collider.shape_scaled().as_trimesh() else {
                continue;
            };
            let identity = rot.0 == Quat::IDENTITY && pos.0 == Vec3::ZERO;
            let local_box = one_sided::aabb_to_local(bevy_box, pos.0, rot.0.inverse());
            for tri_id in trimesh.bvh().intersect_aabb(&local_box) {
                let tri = trimesh.triangle(tri_id);
                let world = |v: Vec3| {
                    if identity {
                        bevy_to_wow(v)
                    } else {
                        bevy_to_wow(pos.0 + rot.0 * v)
                    }
                };
                let v = [world(tri.a), world(tri.b), world(tri.c)];
                if outcode(v[0], min, max) & outcode(v[1], min, max) & outcode(v[2], min, max) != 0
                {
                    continue;
                }
                let plane = plane_from_points(&v[0], &v[1], &v[2]);
                out.records.push(HitRecord {
                    normal: plane.n,
                    d: plane.d,
                    basis: v,
                });
                out.owners.push(entity);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_collision::resolve_clip::{earliest_contact, TraceWorld, PRISM_FACE_TABLE};
    use benilla_collision::resolve_state::MaskSelectInput;
    use benilla_collision::resolve_toolkit::{Aabb, Plane};
    use bevy::ecs::system::RunSystemOnce;

    /// A world with one static trimesh, given in WoW coordinates and wound as the reference lists
    /// it; spawned in Bevy space through [`wow_to_bevy`].
    fn world_with(tris_wow: &[[[f32; 3]; 3]]) -> App {
        let mut app = App::new();
        app.init_resource::<super::super::MoverTraceExclusions>();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>();
        let mut verts = Vec::new();
        let mut idx = Vec::new();
        for t in tris_wow {
            let i = verts.len() as u32;
            verts.extend(t.iter().map(|v| wow_to_bevy(*v)));
            idx.push([i, i + 1, i + 2]);
        }
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(verts, idx),
            Transform::default(),
        ));
        app.update();
        app
    }

    /// A WoW floor quad at height `z` over x, y in ±10, wound up (+z).
    fn floor(z: f32) -> Vec<[[f32; 3]; 3]> {
        let (a, b, c, d) = (
            [-10.0, -10.0, z],
            [10.0, -10.0, z],
            [10.0, 10.0, z],
            [-10.0, 10.0, z],
        );
        vec![[a, b, c], [a, c, d]]
    }

    fn query(app: &mut App, min: [f32; 3], max: [f32; 3]) -> (bool, Facets) {
        app.world_mut()
            .run_system_once(move |world: WorldCollision| {
                let mut out = Facets::default();
                let ok = world.query_facets(min, max, WorldCollision::UNIT_MOVER_CLASS, &mut out);
                (ok, out)
            })
            .unwrap()
    }

    #[test]
    fn a_floor_comes_back_in_wow_axes_with_its_plane() {
        let mut app = world_with(&floor(2.0));
        let (ok, facets) = query(&mut app, [-1.0, -1.0, 1.5], [1.0, 1.0, 4.0]);
        assert!(ok);
        assert_eq!(facets.len(), 2, "both floor facets reach into the box");
        for r in &facets.records {
            assert_eq!(r.normal, [0.0, 0.0, 1.0], "a floor faces +z in WoW axes");
            assert_eq!(r.d, -2.0, "d = −n·v0 at z = 2");
            assert!(
                r.basis.iter().all(|v| v[2] == 2.0),
                "vertices keep their WoW z"
            );
        }
    }

    #[test]
    fn a_facet_wholly_outside_one_side_is_left_out() {
        // The floor at z = 2 lies above a box topping out at 1.9: every vertex is outside its
        // max-z side by more than the epsilon.
        let mut app = world_with(&floor(2.0));
        let (ok, facets) = query(&mut app, [-1.0, -1.0, 0.0], [1.0, 1.0, 1.9]);
        assert!(ok);
        assert!(facets.is_empty(), "nothing in the box: {}", facets.len());
        // Within the epsilon (0.0194) it is in: the reference's outcode keeps a touching facet.
        let (_, near) = query(&mut app, [-1.0, -1.0, 0.0], [1.0, 1.0, 1.99]);
        assert_eq!(near.len(), 2, "a facet within the epsilon is gathered");
    }

    #[test]
    fn the_reference_sweep_drops_onto_a_gathered_floor() {
        // End to end: the gathered list fed to `earliest_contact` (`0x632ba0`) stops a volume
        // standing 1 yd above the floor after 1 yd of a 3 yd drop.
        let mut app = world_with(&floor(2.0));
        let (r, h) = (0.3f32, 2.0f32);
        let pos = [0.0f32, 0.0, 3.0];
        let (ok, facets) = query(&mut app, [-1.0, -1.0, -1.0], [1.0, 1.0, 6.0]);
        assert!(ok);
        let mut world = TraceWorld {
            cache_box: Aabb::default(),
            solid: facets.records.clone(),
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
        let mut manifold = [Plane::default(); 5];
        let (mut count, mut t, mut hit) = (0u32, 0.0f32, 0u32);
        assert!(earliest_contact(
            &pos,
            r,
            h,
            0,
            false,
            &[0.0, 0.0, -1.0],
            3.0,
            &mask,
            &facets.records,
            &mut world,
            &PRISM_FACE_TABLE,
            &mut manifold,
            &mut count,
            &mut t,
            &mut hit,
        ));
        assert!((t - 1.0).abs() < 1e-4, "travel {t}");
        assert_eq!(facets.owners.len(), facets.records.len());
        assert!((hit as usize) < facets.len(), "a gathered facet is the hit");
    }

    #[test]
    fn a_live_tile_gathers_its_terrain_and_the_sweep_lands_on_it() {
        // Kalimdor 30_20, Darkshore's beach by the chest rock (5911.1, 607.9), with the install;
        // the data-free run skips. The tile's chunks become one trimesh as the streamer builds it.
        let Some(data) = benilla_formats::wow_data() else {
            return;
        };
        let mut chain = benilla_formats::open_chain(&data).expect("the install opens");
        let tile = benilla_formats::load_tile_mesh(&mut chain, "Kalimdor", 30, 20)
            .expect("Kalimdor_30_20 loads");
        let (x, y) = (5911.1f32, 607.9f32);
        let ground = benilla_formats::terrain_height_at(&tile.chunks, [x, y, 0.0])
            .expect("the beach has terrain under it");
        let mut tris = Vec::new();
        for c in &tile.chunks {
            for t in c.indices.as_chunks::<3>().0 {
                tris.push(t.map(|i| c.positions[i as usize]));
            }
        }
        let mut app = world_with(&tris);
        let (ok, facets) = query(
            &mut app,
            [x - 1.0, y - 1.0, ground - 1.0],
            [x + 1.0, y + 1.0, ground + 3.0],
        );
        assert!(ok);
        assert!(!facets.is_empty(), "the beach is gathered");
        // The facet under the column holds the terrain height there on its plane.
        let under = facets.records.iter().find(|r| {
            let [a, b, c] = r.basis;
            let s =
                |p: [f32; 3], q: [f32; 3]| (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]);
            let (d1, d2, d3) = (s(a, b), s(b, c), s(c, a));
            (d1 >= 0.0 && d2 >= 0.0 && d3 >= 0.0) || (d1 <= 0.0 && d2 <= 0.0 && d3 <= 0.0)
        });
        let r = under.expect("a gathered facet lies under the column");
        let z = -(r.d + r.normal[0] * x + r.normal[1] * y) / r.normal[2];
        assert!(
            (z - ground).abs() < 1e-3,
            "plane z {z} against the terrain's {ground}"
        );
        // The volume dropped from 2 yd above lands with its apex on the beach, give or take the
        // slope its bevels meet first.
        let mut world = TraceWorld {
            cache_box: Aabb::default(),
            solid: facets.records.clone(),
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
        let mut manifold = [Plane::default(); 5];
        let (mut count, mut t, mut hit) = (0u32, 0.0f32, 0u32);
        assert!(earliest_contact(
            &[x, y, ground + 2.0],
            0.3,
            2.0,
            0,
            false,
            &[0.0, 0.0, -1.0],
            3.0,
            &mask,
            &facets.records,
            &mut world,
            &PRISM_FACE_TABLE,
            &mut manifold,
            &mut count,
            &mut t,
            &mut hit,
        ));
        assert!((1.8..=2.0).contains(&t), "drop {t} onto the beach");
    }
}
