//! The unit rig release: a parked unit ([`AnimParked`], off the frustum or its room out of the
//! PVS) gives its skin-palette rig back under table pressure and re-claims it the frame it wakes.
//! The reference neither draws nor animates a pass-2 unit (`0x683dd0`; `0x607da0` re-links only a
//! `MORE_AUDIBLE` creature's model, for its events), so a parked rig's rows are never read; held,
//! they only starve a crowd of bones. The doodad lane ([`crate::doodad_anim`]) does the same for
//! placed props.
//!
//! A release clears every tag naming the slot under the root (the body, its cards, the slotless
//! held items that copied the wearer's slot) and drops each [`RigTwin`] part to its static mesh; an
//! indoor part's probe returns from the slot into its tag. The re-claim reverses it before the
//! frame's pose is evaluated, so the woken frame's rows are written by the pose pass as usual.

use bevy::app::AnimationSystems;
use bevy::ecs::entity::EntityHashMap;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use crate::interior::InteriorLit;
use crate::mesh_tag::{rig_of, with_rig, without_rig};
use crate::rig_anim::AnimParked;
use crate::rig_palette::{RigPalettes, RigPart, RigSkin, RigStarved};

/// Releasing starts below this slot headroom, the doodad reaper's low-water mark.
const RELEASE_LOW_SLOTS: usize = 256;

/// …or below this many contiguous bones, about a hundred and forty character skeletons.
const RELEASE_LOW_BONES: u32 = 16_384;

/// Releases per frame under pressure: a crowd turning away frees its bones over a few frames.
const RELEASE_PER_FRAME: usize = 64;

/// Seconds a unit must be parked before its rig is released, past the gate's own 0.5 s, so a
/// camera swing and back does not churn.
const RELEASE_MIN_PARKED_SECS: f32 = 2.0;

/// On a rig root whose palette rig may be released while it is parked: a unit, a mount or a corpse
/// whose skinned parts carry their [`RigTwin`].
#[derive(Component)]
pub struct ReleasableRig;

/// On a skinned part of a [`ReleasableRig`]: its two meshes, swapped by the release and re-claim.
#[derive(Component)]
pub struct RigTwin {
    pub skinned: Handle<Mesh>,
    pub stat: Handle<Mesh>,
}

/// On a root whose rig was released: what the re-claim needs.
#[derive(Component)]
pub(crate) struct RigReleased {
    bones: u32,
    ibp: Handle<SkinnedMeshInverseBindposes>,
    /// Every entity whose tag named the slot.
    tagged: Vec<Entity>,
}

/// The release and the re-claim, before [`AnimationSystems`]; a parking gate runs before it so a
/// wake re-claims the same frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct RigReleaseSystems;

/// The part query both edges rewrite.
type TagParts<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut MeshTag,
        Option<&'static mut Mesh3d>,
        Option<&'static RigTwin>,
        Has<RigPart>,
        Option<&'static InteriorLit>,
    ),
>;

/// Every entity under `root`, `root` excluded.
fn descendants(root: Entity, kids: &Query<&Children>) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if let Ok(children) = kids.get(e) {
            for &c in children {
                out.push(c);
                stack.push(c);
            }
        }
    }
    out
}

/// Under pressure, release up to [`RELEASE_PER_FRAME`] rigs parked at least
/// [`RELEASE_MIN_PARKED_SECS`], longest parked first. A root with a skinned part that has no
/// [`RigTwin`] is kept: with no static mesh to fall back on, it would draw another rig's rows.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn release_parked_rigs(
    time: Res<Time>,
    palettes: Res<RigPalettes>,
    roots: Query<(Entity, &RigSkin), (With<ReleasableRig>, With<AnimParked>, Without<RigReleased>)>,
    kids: Query<&Children>,
    mut parts: TagParts,
    mut parked_since: Local<EntityHashMap<f32>>,
    mut commands: Commands,
) {
    let now = time.elapsed_secs();
    parked_since.retain(|e, _| roots.contains(*e));
    for (root, _) in &roots {
        parked_since.entry(root).or_insert(now);
    }
    if palettes.slot_headroom() >= RELEASE_LOW_SLOTS
        && palettes.bone_headroom() >= RELEASE_LOW_BONES
    {
        return;
    }
    let mut aged: Vec<(f32, Entity)> = parked_since
        .iter()
        .filter(|&(_, &since)| now - since >= RELEASE_MIN_PARKED_SECS)
        .map(|(&e, &since)| (since, e))
        .collect();
    aged.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut released = 0;
    for (_, root) in aged {
        if released == RELEASE_PER_FRAME {
            break;
        }
        let Ok((_, rig)) = roots.get(root) else {
            continue;
        };
        let slot = rig.slot;
        let tagged: Vec<Entity> = descendants(root, &kids)
            .into_iter()
            .filter(|&e| parts.get(e).is_ok_and(|(t, ..)| rig_of(t.0) == slot))
            .collect();
        if tagged.iter().any(|&e| {
            parts
                .get(e)
                .is_ok_and(|(_, _, twin, posed, _)| posed && twin.is_none())
        }) {
            continue;
        }
        let probe = palettes.probe(slot);
        for &e in &tagged {
            let Ok((mut tag, mesh, twin, posed, lit)) = parts.get_mut(e) else {
                continue;
            };
            let bake = lit.is_some_and(InteriorLit::is_bake).then_some(probe);
            tag.0 = without_rig(tag.0, bake);
            if let (Some(mut mesh), Some(twin)) = (mesh, twin) {
                mesh.0 = twin.stat.clone();
            }
            if posed {
                commands.entity(e).remove::<RigPart>();
            }
        }
        // Removing the `RigSkin` frees the slot and its bones through its hook.
        commands
            .entity(root)
            .try_remove::<RigSkin>()
            .try_insert(RigReleased {
                bones: rig.bones(),
                ibp: rig.ibp().clone(),
                tagged,
            });
        parked_since.remove(&root);
        released += 1;
    }
}

/// Re-claim the rig of every released root that woke, the release's inverse; a full table leaves
/// it released (static) and retries next frame. A root rebuilt while released (a display swap
/// attaches a fresh rig) only drops the stale record.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn reclaim_woken_rigs(
    mut palettes: ResMut<RigPalettes>,
    roots: Query<(Entity, &RigReleased, Has<RigSkin>, Has<AnimParked>)>,
    kids: Query<&Children>,
    mut parts: TagParts,
    mut commands: Commands,
) {
    for (root, released, rebuilt, parked) in &roots {
        if rebuilt {
            commands.entity(root).try_remove::<RigReleased>();
            continue;
        }
        if parked {
            continue;
        }
        let Some(rig) =
            RigSkin::allocate_bones(&mut palettes, released.bones, released.ibp.clone())
        else {
            continue;
        };
        let slot = rig.slot;
        // The parts released, and any twin a redress spawned meanwhile (slotless, static).
        let mut targets = released.tagged.clone();
        for e in descendants(root, &kids) {
            if !targets.contains(&e)
                && parts
                    .get(e)
                    .is_ok_and(|(t, _, twin, ..)| twin.is_some() && rig_of(t.0) == 0)
            {
                targets.push(e);
            }
        }
        for e in targets {
            let Ok((mut tag, mesh, twin, _, lit)) = parts.get_mut(e) else {
                continue; // despawned while released
            };
            if rig_of(tag.0) != 0 {
                continue; // re-tagged by another writer meanwhile
            }
            if let Some(probe) = lit.and_then(InteriorLit::bake_probe) {
                palettes.set_probe(slot, probe);
            }
            tag.0 = with_rig(tag.0, slot);
            if let (Some(mut mesh), Some(twin)) = (mesh, twin) {
                mesh.0 = twin.skinned.clone();
                commands.entity(e).insert(RigPart(root));
            }
        }
        // Liveness-checked at apply, as the doodad promote: only the hook frees the slot.
        commands.queue(move |world: &mut World| match world.get_entity_mut(root) {
            Ok(mut e) => {
                e.insert(rig).remove::<(RigReleased, RigStarved)>();
            }
            Err(_) => {
                let slot = rig.slot;
                world.resource_mut::<RigPalettes>().free(slot);
            }
        });
    }
}

/// How many roots are released now, for the `[rig-census]` line.
pub(crate) fn released_count(q: &Query<(), With<RigReleased>>) -> usize {
    q.iter().count()
}

/// Ordered against the other `MeshTag`/`Mesh3d` writers of the frame: after the doodad gate, the
/// other slot claimer, and before the depth-prime and straddle twins, which copy the tags.
pub fn plugin(app: &mut App) {
    app.configure_sets(
        PostUpdate,
        RigReleaseSystems
            .before(AnimationSystems)
            .after(crate::doodad_anim::gate_doodad_anim)
            .before(crate::zfill::sync_zfill_twins),
    )
    .add_systems(
        PostUpdate,
        (release_parked_rigs, reclaim_woken_rigs)
            .chain()
            .in_set(RigReleaseSystems),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh_tag::{probe_bits, spawn_tag};

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((
            bevy::MinimalPlugins
                .build()
                .disable::<bevy::time::TimePlugin>(),
            AssetPlugin::default(),
        ));
        app.init_resource::<Time>();
        app.init_resource::<RigPalettes>();
        app.init_asset::<Mesh>();
        app.init_asset::<SkinnedMeshInverseBindposes>();
        app.add_systems(Update, (release_parked_rigs, reclaim_woken_rigs).chain());
        app
    }

    /// A unit with a 100-bone rig, one skinned twin part and one slotless held-item part that
    /// copied the slot, as the attach path builds them.
    fn unit(app: &mut App) -> (Entity, Entity, Entity, u16) {
        let rig = {
            let mut p = app.world_mut().resource_mut::<RigPalettes>();
            RigSkin::allocate_bones(&mut p, 100, Handle::default()).unwrap()
        };
        let slot = rig.slot;
        let (skinned, stat) = {
            let meshes = app.world_mut().resource_mut::<Assets<Mesh>>();
            (meshes.reserve_handle(), meshes.reserve_handle())
        };
        let root = app.world_mut().spawn((rig, ReleasableRig)).id();
        let body = app
            .world_mut()
            .spawn((
                ChildOf(root),
                Mesh3d(skinned.clone()),
                MeshTag(spawn_tag(slot, 1.0)),
                RigTwin { skinned, stat },
                RigPart(root),
            ))
            .id();
        let anchor = app.world_mut().spawn(ChildOf(root)).id();
        let item = app
            .world_mut()
            .spawn((ChildOf(anchor), MeshTag(spawn_tag(slot, 1.0))))
            .id();
        (root, body, item, slot)
    }

    fn advance(app: &mut App, secs: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs_f32(secs));
        app.update();
    }

    fn tag(app: &App, e: Entity) -> u32 {
        app.world().get::<MeshTag>(e).unwrap().0
    }

    /// Fill the table down to `headroom_bones` contiguous bones, holding the rigs.
    fn squeeze(app: &mut App, headroom_bones: u32) -> RigSkin {
        let mut p = app.world_mut().resource_mut::<RigPalettes>();
        let n = p.bone_headroom() - headroom_bones;
        RigSkin::allocate_bones(&mut p, n, Handle::default()).unwrap()
    }

    #[test]
    fn a_parked_unit_keeps_its_rig_while_the_table_has_room() {
        let mut app = app();
        let (root, ..) = unit(&mut app);
        app.world_mut().entity_mut(root).insert(AnimParked);
        app.update();
        advance(&mut app, RELEASE_MIN_PARKED_SECS + 1.0);
        assert!(
            app.world().get::<RigSkin>(root).is_some(),
            "no pressure ⇒ no churn"
        );
    }

    #[test]
    fn under_pressure_a_parked_unit_releases_and_reclaims_when_it_wakes() {
        let mut app = app();
        let (root, body, item, slot) = unit(&mut app);
        let _hoard = squeeze(&mut app, 1000);
        let before = app.world().resource::<RigPalettes>().occupancy().1;
        app.world_mut().entity_mut(root).insert(AnimParked);
        app.update();
        assert!(
            app.world().get::<RigSkin>(root).is_some(),
            "not parked long enough yet"
        );
        advance(&mut app, RELEASE_MIN_PARKED_SECS + 0.1);
        app.update(); // the queued removal applies
        let e = app.world().entity(root);
        assert!(e.get::<RigSkin>().is_none() && e.contains::<RigReleased>());
        assert_eq!(
            app.world().resource::<RigPalettes>().occupancy().1,
            before - 100,
            "the bones went back"
        );
        let twin_stat = app.world().get::<RigTwin>(body).unwrap().stat.clone();
        assert_eq!(app.world().get::<Mesh3d>(body).unwrap().0, twin_stat);
        assert!(!app.world().entity(body).contains::<RigPart>());
        assert_eq!(rig_of(tag(&app, body)), 0);
        assert_eq!(
            rig_of(tag(&app, item)),
            0,
            "the held item no longer names the slot"
        );

        // Wake: the rig, the meshes and every tag come back the same frame.
        app.world_mut().entity_mut(root).remove::<AnimParked>();
        app.update();
        let new_slot = app.world().get::<RigSkin>(root).expect("re-claimed").slot;
        assert!(!app.world().entity(root).contains::<RigReleased>());
        let twin_skinned = app.world().get::<RigTwin>(body).unwrap().skinned.clone();
        assert_eq!(app.world().get::<Mesh3d>(body).unwrap().0, twin_skinned);
        assert!(app.world().entity(body).contains::<RigPart>());
        assert_eq!(rig_of(tag(&app, body)), new_slot);
        assert_eq!(rig_of(tag(&app, item)), new_slot);
        let _ = slot;
    }

    #[test]
    fn an_indoor_parts_probe_returns_to_its_tag_and_back_to_the_slot() {
        let mut app = app();
        let (root, _, item, slot) = unit(&mut app);
        // The item stands indoors on the Bake law: its probe rides the slot.
        let mut lit = InteriorLit::new(crate::interior::InteriorKind::Matte, Handle::default());
        lit.set_bake_for_tests(6660);
        app.world_mut().entity_mut(item).insert(lit);
        app.world_mut()
            .resource_mut::<RigPalettes>()
            .set_probe(slot, 6660);
        let _hoard = squeeze(&mut app, 1000);
        app.world_mut().entity_mut(root).insert(AnimParked);
        app.update();
        advance(&mut app, RELEASE_MIN_PARKED_SECS + 0.1);
        app.update();
        assert_eq!(
            tag(&app, item) & !crate::mesh_tag::INTERIOR_FOG_BIT,
            probe_bits(6660) & !crate::mesh_tag::INTERIOR_FOG_BIT,
            "released: the probe is back in the payload"
        );
        app.world_mut().entity_mut(root).remove::<AnimParked>();
        app.update();
        let new_slot = app.world().get::<RigSkin>(root).unwrap().slot;
        assert_eq!(app.world().resource::<RigPalettes>().probe(new_slot), 6660);
    }

    #[test]
    fn a_unit_rebuilt_while_released_drops_the_stale_record() {
        let mut app = app();
        let (root, ..) = unit(&mut app);
        let _hoard = squeeze(&mut app, 1000);
        app.world_mut().entity_mut(root).insert(AnimParked);
        app.update();
        advance(&mut app, RELEASE_MIN_PARKED_SECS + 0.1);
        app.update();
        assert!(app.world().entity(root).contains::<RigReleased>());
        // A display swap attaches a fresh rig while it is still parked.
        let fresh = {
            let mut p = app.world_mut().resource_mut::<RigPalettes>();
            RigSkin::allocate_bones(&mut p, 100, Handle::default()).unwrap()
        };
        let fresh_slot = fresh.slot;
        app.world_mut().entity_mut(root).insert(fresh);
        app.update();
        assert!(!app.world().entity(root).contains::<RigReleased>());
        assert_eq!(app.world().get::<RigSkin>(root).unwrap().slot, fresh_slot);
    }

    #[test]
    fn a_skinned_part_without_a_twin_keeps_its_rig() {
        let mut app = app();
        let (root, body, ..) = unit(&mut app);
        app.world_mut().entity_mut(body).remove::<RigTwin>();
        let _hoard = squeeze(&mut app, 1000);
        app.world_mut().entity_mut(root).insert(AnimParked);
        app.update();
        advance(&mut app, RELEASE_MIN_PARKED_SECS + 0.1);
        app.update();
        assert!(app.world().get::<RigSkin>(root).is_some());
    }
}
