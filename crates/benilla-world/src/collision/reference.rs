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
//! map object, doodad order, because the facets come from avian's colliders, which keep no such
//! order; the sweep takes the later record on an exact distance tie (`0x6327e2`), so only such
//! ties can tell the two apart. A placed collider's vertices are its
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
        self.query_facets_gated((min, max), min, max, mask, out)
    }

    /// [`Self::query_facets`] gathering over `min..max` but answering the readiness of the
    /// reference's own box `gate`, which `min..max` holds: the reference mover widens its gather to
    /// cover the sweeps that would re-gather, and the gate must stay the reference's.
    pub fn query_facets_gated(
        &self,
        gate: ([f32; 3], [f32; 3]),
        min: [f32; 3],
        max: [f32; 3],
        mask: u32,
        out: &mut Facets,
    ) -> bool {
        out.clear();
        if !self.gather_ready(gate.0, gate.1, mask) {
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
    pub(super) fn world_with_pub(tris_wow: &[[[f32; 3]; 3]]) -> App {
        world_with(tris_wow)
    }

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

/// The reference mover on Darkshore's chest rock, offline: the tile's terrain and the doodad hulls
/// around the rock from the install, run through [`benilla_collision::assemble`] from many
/// approaches. The data-free run skips.
#[cfg(test)]
mod chest_rock {
    use super::*;
    use benilla_collision::assemble::{resolve, Body, World};
    use benilla_collision::gravity_fall::{fall_displacement_ms_transport, Cm};
    use benilla_collision::resolve_integrator::IntegState;
    use bevy::ecs::system::RunSystemOnce;

    const JUMP_VEL: f32 = -7.955_547_3;
    const FRAME_MS: i32 = 20;
    const RUN: f32 = 7.0;
    /// The chest on the rock (Kalimdor 5901.2, 615.2).
    const ROCK: [f32; 2] = [5901.2, 615.2];

    struct Live<'a, 'w, 's> {
        world: &'a WorldCollision<'w, 's>,
        facets: Facets,
    }

    impl World for Live<'_, '_, '_> {
        fn query(
            &mut self,
            gate: ([f32; 3], [f32; 3]),
            min: [f32; 3],
            max: [f32; 3],
            out: &mut Vec<HitRecord>,
        ) -> bool {
            let ok = self.world.query_facets_gated(
                gate,
                min,
                max,
                WorldCollision::UNIT_MOVER_CLASS,
                &mut self.facets,
            );
            out.clear();
            out.extend_from_slice(&self.facets.records);
            ok
        }
    }

    fn fall_drop(st: &IntegState, ms: i32) -> f32 {
        let t = st.f78.wrapping_add(ms) as u32;
        let cm = Cm {
            flags: st.flags,
            fall_time_ms: t,
            fall_vel: st.fa0,
            field_18: st.pos[2],
            field_7c: st.f7c,
            terminal_land: 60.148,
            terminal_swim: 7.0,
        };
        fall_displacement_ms_transport(&cm, t, st.pos[2]) as f32
    }

    /// The rock's surroundings as WoW triangles: the tile's terrain and every doodad hull within
    /// 40 yd of the chest, placed as the streamer places them.
    fn rock_world() -> Option<Vec<[[f32; 3]; 3]>> {
        let data = benilla_formats::wow_data()?;
        let mut chain = benilla_formats::open_chain(&data).ok()?;
        let tile = benilla_formats::load_tile_mesh(&mut chain, "Kalimdor", 30, 20).ok()?;
        let mut tris = Vec::new();
        for c in &tile.chunks {
            for t in c.indices.as_chunks::<3>().0 {
                tris.push(t.map(|i| c.positions[i as usize]));
            }
        }
        for d in &tile.doodads {
            let (dx, dy) = (d.position[0] - ROCK[0], d.position[1] - ROCK[1]);
            if dx * dx + dy * dy > 40.0 * 40.0 {
                continue;
            }
            let Ok(hull) = benilla_formats::load_m2_collision_hull(&mut chain, &d.model) else {
                continue;
            };
            let transform = Transform {
                translation: wow_to_bevy(d.position),
                rotation: benilla_assets::coords::placement_rotation(d.rotation),
                scale: Vec3::splat(d.scale),
            };
            let Some((verts, idx)) =
                crate::terrain_stream::placement_collider_data(Some(&hull), &transform)
            else {
                continue;
            };
            for t in idx {
                tris.push(t.map(|i| bevy_to_wow(verts[i as usize])));
            }
        }
        Some(tris)
    }

    /// One approach: run from `start` toward the chest, jump at frame `first` and, if standing,
    /// again at `first + gap`; returns the highest feet and the highest feet stood on.
    fn approach(world: &WorldCollision, start: [f32; 3], first: usize, gap: usize) -> (f32, f32) {
        let mut live = Live {
            world,
            facets: Facets::default(),
        };
        let (hx, hy) = (ROCK[0] - start[0], ROCK[1] - start[1]);
        let l = (hx * hx + hy * hy).sqrt();
        let heading = [hx / l, hy / l];
        let mut body = Body {
            st: IntegState {
                pos: start,
                flags: 0x2001, // forward, falling onto the ground first
                radius: 0.388_888_9,
                vmax_land: 60.148,
                vmax_swim: 7.0,
                f84: RUN,
                f68: heading[0],
                f6c: heading[1],
                ..Default::default()
            },
            height: 2.027_777_7,
            floor: start[2],
            step_height: 1.0,
            player_driven: true,
            hover_rise: 7.0,
            support_pt: [0.0, 0.0, 1.0],
        };
        let mut buf = Vec::new();
        let step = RUN * FRAME_MS as f32 / 1000.0;
        let (mut top, mut stood) = (f32::MIN, f32::MIN);
        for i in 0..150 {
            let press = i == first || i == first + gap;
            if press && body.st.flags & 0x2000 == 0 {
                body.st.flags |= 0x2000;
                body.st.fa0 = JUMP_VEL;
                body.st.f7c = body.st.pos[2];
                body.st.f78 = 0;
                body.st.f84 = RUN;
                body.st.f68 = heading[0];
                body.st.f6c = heading[1];
            }
            resolve(
                &mut body,
                [heading[0] * step, heading[1] * step, 0.0],
                FRAME_MS,
                &mut buf,
                &mut live,
                fall_drop,
            );
            top = top.max(body.st.pos[2]);
            if body.st.flags & 0x2000 == 0 {
                stood = stood.max(body.st.pos[2]);
            }
        }
        (top, stood)
    }

    #[test]
    fn the_chest_rock_is_climbed_only_from_a_few_approaches() {
        let Some(tris) = rock_world() else {
            return;
        };
        let mut app = super::tests::world_with_pub(&tris);
        let report = app
            .world_mut()
            .run_system_once(|world: WorldCollision| {
                let mut lines = Vec::new();
                let mut climbs = 0;
                let mut runs = 0;
                for k in 0..32 {
                    let a = k as f32 * std::f32::consts::TAU / 32.0;
                    let start = [ROCK[0] + 11.0 * a.cos(), ROCK[1] + 11.0 * a.sin(), 3.0];
                    let mut row = String::new();
                    for first in (24usize..=48).step_by(3) {
                        for gap in [16usize, 20, 24, 28] {
                            let (top, stood) = approach(&world, start, first, gap);
                            runs += 1;
                            let up = stood > 4.5;
                            climbs += usize::from(up);
                            row.push(if up {
                                '#'
                            } else if top > 3.0 {
                                '+'
                            } else {
                                '.'
                            });
                        }
                        row.push(' ');
                    }
                    lines.push(format!("{:5.1}° {row}", a.to_degrees()));
                }
                (climbs, runs, lines)
            })
            .unwrap();
        let (climbs, runs, lines) = report;
        eprintln!("CHEST ROCK: {climbs} of {runs} approaches stand on top (# stood above 4.5 yd, + rose above 3)");
        for l in &lines {
            eprintln!("  {l}");
        }
        // Thorsten, 2026-12-04: in the original client the rock is climbable "only at a few spots".
        assert!(climbs > 0, "the rock can be climbed from somewhere");
        assert!(
            climbs * 20 < runs,
            "only a few approaches climb: {climbs} of {runs}"
        );
    }
}
