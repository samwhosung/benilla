//! Live appearance changes: a unit's display rebuild swaps its model in place, and a values
//! delta that moves `OBJECT_FIELD_SCALE_X` eases the render scale.
//!
//! The reference's display handler rebuilds the model (`0x60abe0`) when the display record changed
//! (`0x60ae10`, against `[unit+0xb34]`), re-resolving its model facts (`0x60afb0`) and the stand or
//! ride animation (`0x60ce70`): an instant swap, a ghost's revive too. Its scale handler eases
//! over 2 s with a cosine smoothstep (`0x614bbf`). A unit swaps on the update's own rebuild
//! ([`DisplayRebuilt`]), so a new display naming the same records keeps the body, as `0x60ae10`
//! keeps it. A game object or corpse keeps the model its create gave it: no watcher of either
//! covers its display id (the game object's, `0x5f8820`, watch its flags, state, art kit and
//! animation progress; the corpse's, `0x5d5f60`, its flags and dynamic flags). The corpse's flags
//! watcher rebuilds its body (`0x5d5fa0` → `0x5d6d60`), the in-place flesh-to-bones flip, which
//! is not built: vmangos removes the corpse and adds a separate bones object under the same guid
//! (`Map.cpp:3608-3649`). Here a swap tears the visual down for
//! `attach_entity_visuals` to rebuild without the spawn fade, first ending the unit's spell effects
//! as the rebuild's `0x60ac10` loop does ([`super::spell_fx::RebuildFx`]); the auras' and the
//! channel's re-spawn on the new body.

use benilla_protocol::EntityKind;
use bevy::prelude::*;

use crate::net::{Guid, NetEntity, ObjectStore};

use super::collision_height::{collision_height_for, CollisionHeight};
use super::{Creatures, VisualAttached};

/// The reference's scale-ease window: 2 s, cosine smoothstep (`0x614bbf`).
const SCALE_EASE_SECS: f32 = 2.0;

/// The display id the visual was built with, cube included.
#[derive(Component)]
pub(crate) struct AppliedDisplay(pub(crate) Option<u32>);

/// The reference rebuilt this unit's display (`0x60abe0`): the display watcher (`0x6049b5`), the
/// health watcher's return to life (`0x604835`) or slot 3 (`0x5fbe28`) found a new record set
/// (`0x60ae10`). `at` is that watcher's place among the packet's edges.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct DisplayRebuilt {
    pub(crate) entity: Entity,
    pub(crate) at: crate::lanes::Stamp,
    /// The row it resolved (`+0xb34`, `0x60afb0`), which the body is built from: a later
    /// packet's id naming the same records (`0x60ae10`) leaves it.
    pub(crate) display_id: u32,
}

/// A unit's display rebuild, which tore down the visual it had, if any. The reference's rebuild
/// ends by replaying the pending morph's impact kit (`0x60ad67`), which `crate::creature_anim`'s
/// morph-latch watcher does on this edge.
#[derive(Message, Clone, Copy)]
pub(crate) struct DisplaySwapped {
    pub(crate) entity: Entity,
    /// The rebuild's place ([`DisplayRebuilt::at`]), at which `spell_fx` ends the kit starts the
    /// wire put before it.
    pub(crate) at: crate::lanes::Stamp,
}

/// A render-scale ease toward [`NetEntity::scale`], written absolutely each tick so a mid-ease
/// rebuild's snap is overwritten.
#[derive(Component)]
pub(super) struct ScaleEase {
    from: f32,
    to: f32,
    elapsed: f32,
}

/// A unit's rebuild at `at` (`0x60abe0`), short of its body: the loop `0x60ac10` stops every
/// effect the unit holds, kit sounds included (`0x61fedc`), and the tail replays the morph latch
/// (`0x60ad67`) off [`DisplaySwapped`].
fn rebuild_edges(
    commands: &mut Commands,
    fx: &mut super::spell_fx::RebuildFx,
    swapped: &mut MessageWriter<DisplaySwapped>,
    kit_sounds: &mut MessageWriter<crate::creature_anim::SpellKitSound>,
    entity: Entity,
    at: crate::lanes::Stamp,
) {
    swapped.write(DisplaySwapped { entity, at });
    fx.end_all(commands, entity, super::spell_fx::Rebuild::Display);
    kit_sounds.write(crate::creature_anim::SpellKitSound::Rebuilt { entity, at });
}

/// Each attached entity's live appearance against what its visual was built with: a unit's
/// rebuild ([`DisplayRebuilt`]) swaps the model, a scale move arms the 2 s ease, and a change of the native display or `SCALE_X` restamps
/// [`CollisionHeight`]. A unit rebuilt before its visual attached builds the new display.
/// Mount children carry no [`ObjectStore`]: their display is the host's field, diffed by
/// `mount::reseat_mounts`.
#[allow(clippy::type_complexity)]
pub(super) fn refresh_live_display(
    mut commands: Commands,
    creatures: Option<Res<Creatures>>,
    mut entities: Query<
        (
            Entity,
            &Guid,
            &mut NetEntity,
            &ObjectStore,
            &AppliedDisplay,
            Option<&CollisionHeight>,
            &Transform,
        ),
        // A torn-down unit is freed, not rebuilt (`0x464920`).
        (
            With<VisualAttached>,
            Without<benilla_world::model_fade::DespawnFade>,
        ),
    >,
    mut unattached: Query<
        &mut NetEntity,
        (
            Without<VisualAttached>,
            Without<benilla_world::model_fade::DespawnFade>,
        ),
    >,
    mut rebuilds: MessageReader<DisplayRebuilt>,
    mut swapped: MessageWriter<DisplaySwapped>,
    mut fx: super::spell_fx::RebuildFx,
    mut kit_sounds: MessageWriter<crate::creature_anim::SpellKitSound>,
) {
    // This frame's unit rebuilds, the latest of each unit's with the row it resolved: it ends
    // whatever came before it.
    let mut rebuilt: bevy::ecs::entity::EntityHashMap<(crate::lanes::Stamp, u32)> = default();
    for r in rebuilds.read() {
        let latest = rebuilt.entry(r.entity).or_insert((r.at, r.display_id));
        if r.at >= latest.0 {
            *latest = (r.at, r.display_id);
        }
    }
    for (&entity, &(at, row)) in &rebuilt {
        // A unit with no body yet rebuilds all the same, short of the teardown: what it held
        // ends, the morph latch replays, and the body built later is the row's.
        if let Ok(mut net) = unattached.get_mut(entity) {
            net.display_id = Some(row);
            rebuild_edges(
                &mut commands,
                &mut fx,
                &mut swapped,
                &mut kit_sounds,
                entity,
                at,
            );
        }
    }
    for (entity, guid, mut net, store, applied, height, tf) in &mut entities {
        // ── The display swap ─────────────────────────────────────────────────────────────────
        // A unit takes the row its update's rebuild resolved; only a unit's display is watched.
        if let Some(&(at, to)) = rebuilt.get(&entity) {
            info!(
                "display swap: guid {:016x} {:?} {:?} -> {} (instant, the 0x60abe0 rebuild)",
                guid.0, net.kind, applied.0, to
            );
            net.display_id = Some(to);
            rebuild_edges(
                &mut commands,
                &mut fx,
                &mut swapped,
                &mut kit_sounds,
                entity,
                at,
            );
            // `attach_entity_visuals` rebuilds from scratch, fade-skipped by `Reattached`.
            commands
                .entity(entity)
                .despawn_related::<Children>()
                .remove::<(
                    VisualAttached,
                    AppliedDisplay,
                    super::equipment::AppliedEquipment,
                    super::mount::AppliedMount,
                    super::mount::MountChild,
                    AnimationPlayer,
                    bevy::animation::transition::AnimationTransitions,
                    AnimationGraphHandle,
                    benilla_assets::ModelAnimations,
                    crate::creature_anim::AnimDriver,
                    (
                        benilla_world::rig_anim::RigPose,
                        crate::creature_anim::BodyTwist,
                        benilla_world::rig_anim::GlobalSeqDrive,
                    ),
                    benilla_world::rig_palette::RigSkin,
                    super::BoneAttach,
                    super::equipment::HeldAttached,
                )>()
                .insert(super::equipment::Reattached);
        }

        // ── The scale ease ───────────────────────────────────────────────────────────────────
        // The kinds the create path scales: a kind whose create ignored the field ignores its
        // deltas too, or the first delta would undo the create's 1.0.
        let scaled_kind = matches!(
            net.kind,
            EntityKind::Unit | EntityKind::Player | EntityKind::GameObject | EntityKind::Corpse
        );
        if let Some(live) = store.0.object_scale_x().filter(|s| *s > 0.0 && scaled_kind) {
            if live != net.scale {
                info!(
                    "scale change: guid {:016x} {} -> {} (2 s cosine ease, 0x614bbf)",
                    guid.0, net.scale, live
                );
                net.scale = live;
                commands.entity(entity).insert(ScaleEase {
                    from: tf.scale.x,
                    to: live,
                    elapsed: 0.0,
                });
            }
        }

        // ── The collision prism ──────────────────────────────────────────────────────────────
        // From the native display (`[unit+0x110]+0x1f8`) and `SCALE_X`, not the rendered swap
        // above; recomputed and diffed each frame, as no change gate covers both. It snaps to the
        // target scale: easing it would drag the depth lines through two seconds of depths.
        let prism = super::collision_height::prism_display_id(Some(store), net.display_id);
        let h = collision_height_for(creatures.as_deref(), prism, net.scale);
        if height != Some(&h) {
            debug!(
                "collision height restamp: guid {:016x} {:?} -> {:.3} (native display {:?}, \
                 rendered {:?}, scale {:.3})",
                guid.0,
                height.map(|c| c.0),
                h.0,
                prism,
                net.display_id,
                net.scale
            );
            commands.entity(entity).insert(h);
        }
    }
}

/// Tick every [`ScaleEase`], `from + (to − from) · (0.5 − 0.5·cos(π·t/2 s))` (`0x614bbf`), then
/// land exactly on the target.
pub(super) fn tick_scale_ease(
    mut commands: Commands,
    time: Res<Time>,
    mut easing: Query<(Entity, &mut Transform, &mut ScaleEase)>,
) {
    for (entity, mut tf, mut ease) in &mut easing {
        ease.elapsed += time.delta_secs();
        let t = (ease.elapsed / SCALE_EASE_SECS).min(1.0);
        let w = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
        tf.scale = Vec3::splat(ease.from + (ease.to - ease.from) * w);
        if t >= 1.0 {
            tf.scale = Vec3::splat(ease.to);
            commands.entity(entity).remove::<ScaleEase>();
        }
    }
}

/// A rebuild of a body that was drawn, benilla's own palette heal: its composite is forced, so the
/// body never drops out for frames as an arriving one waits, and rebuilds at once as it always has.
#[derive(Component)]
pub(super) struct ShownRebuild;

/// Palette headroom the healer waits for, under the doodad reaper's low-water (256) so the reaper
/// makes room first; rebuilding into a tight table would starve again.
const HEAL_MIN_HEADROOM: usize = 128;

/// Contiguous bones the healer waits for, a few character skeletons: with slots free but the bone
/// slab exhausted, a rebuild is denied again and the healer would tear bodies down for nothing.
const HEAL_MIN_BONES: u32 = 512;

/// Rebuilds per frame, so a starved stream-in burst heals over a second or two, not in one spike.
const HEAL_PER_FRAME: usize = 2;

/// Rebuild drawn units whose attach was denied a palette rig (`RigStarved`), which otherwise stay at
/// bind pose: the display swap's teardown, fade-skipped; a table full again re-marks them.
#[allow(clippy::type_complexity)] // one query's two-marker filter
pub(super) fn heal_rig_starved(
    mut commands: Commands,
    palettes: Res<benilla_world::rig_palette::RigPalettes>,
    starved: Query<
        (Entity, &Guid),
        (
            With<benilla_world::rig_palette::RigStarved>,
            With<VisualAttached>,
            Without<benilla_world::model_fade::DespawnFade>,
            // A parked body is neither drawn nor animated (`0x683dd0`): it heals when it wakes,
            // not into a table that would release it again.
            Without<benilla_world::rig_anim::AnimParked>,
        ),
    >,
    mut fx: super::spell_fx::RebuildFx,
) {
    if starved.is_empty()
        || palettes.slot_headroom() < HEAL_MIN_HEADROOM
        || palettes.bone_headroom() < HEAL_MIN_BONES
    {
        return;
    }
    for (entity, guid) in starved.iter().take(HEAL_PER_FRAME) {
        info!(
            "rig heal: guid {:016x} was denied a palette rig at attach — rebuilding (0x60abe0 shape)",
            guid.0
        );
        fx.end_all(&mut commands, entity, super::spell_fx::Rebuild::Heal);
        commands
            .entity(entity)
            .despawn_related::<Children>()
            .remove::<(
                VisualAttached,
                AppliedDisplay,
                super::equipment::AppliedEquipment,
                super::mount::AppliedMount,
                super::mount::MountChild,
                AnimationPlayer,
                bevy::animation::transition::AnimationTransitions,
                AnimationGraphHandle,
                benilla_assets::ModelAnimations,
                crate::creature_anim::AnimDriver,
                (
                    benilla_world::rig_anim::RigPose,
                    crate::creature_anim::BodyTwist,
                    benilla_world::rig_anim::GlobalSeqDrive,
                ),
                benilla_world::rig_palette::RigSkin,
                super::BoneAttach,
                super::equipment::HeldAttached,
                benilla_world::rig_palette::RigStarved,
            )>()
            .insert((super::equipment::Reattached, ShownRebuild));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_starved_unit_rebuilds_when_the_table_has_room_and_waits_when_it_has_not() {
        let mut app = App::new();
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.add_systems(Update, heal_rig_starved);
        let child = app.world_mut().spawn_empty().id();
        let unit = app
            .world_mut()
            .spawn((
                benilla_world::rig_palette::RigStarved,
                VisualAttached,
                crate::net::Guid(0xB0B),
                AppliedDisplay(Some(7)),
            ))
            .add_child(child)
            .id();

        // Fill the table past the heal's minimum headroom: the unit is left alone.
        let hoard: Vec<benilla_world::rig_palette::RigSkin> = {
            let mut palettes = app
                .world_mut()
                .resource_mut::<benilla_world::rig_palette::RigPalettes>();
            (0..(benilla_world::mesh_tag::RIG_SLOT_CAPACITY - HEAL_MIN_HEADROOM / 2))
                .filter_map(|_| {
                    benilla_world::rig_palette::RigSkin::allocate_bones(
                        &mut palettes,
                        1,
                        Handle::default(),
                    )
                })
                .collect()
        };
        app.update();
        assert!(
            app.world().entity(unit).contains::<VisualAttached>(),
            "no headroom ⇒ the healer waits"
        );

        // Room opens, as the reaper makes it in the app: the rebuild teardown lands.
        {
            let mut palettes = app
                .world_mut()
                .resource_mut::<benilla_world::rig_palette::RigPalettes>();
            for rig in hoard.iter().take(HEAL_MIN_HEADROOM) {
                let slot = rig.slot;
                palettes.free(slot);
            }
        }
        app.update();
        let e = app.world().entity(unit);
        assert!(!e.contains::<VisualAttached>(), "attach re-armed");
        assert!(
            !e.contains::<benilla_world::rig_palette::RigStarved>(),
            "marker consumed"
        );
        assert!(
            e.contains::<super::super::equipment::Reattached>(),
            "fade-skipped rebuild — a heal is not a spawn"
        );
        assert!(
            app.world().get_entity(child).is_err(),
            "the old visual's children despawned"
        );
    }

    /// The display swap's and the rig heal's teardowns drop the driver for the new model and keep
    /// the unit's committed sheath state, as the model rebuild (`0x60abe0`) leaves `[+0xd40]`.
    #[test]
    fn a_rebuild_keeps_the_committed_sheath_state() {
        let mut app = App::new();
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.add_message::<DisplaySwapped>();
        app.add_message::<DisplayRebuilt>();
        app.add_message::<crate::creature_anim::SpellKitSound>();
        app.add_systems(Update, (refresh_live_display, heal_rig_starved));
        let unit = |app: &mut App, display: u32| {
            app.world_mut()
                .spawn((
                    VisualAttached,
                    crate::net::Guid(0xB0B),
                    NetEntity {
                        kind: EntityKind::Unit,
                        display_id: Some(7),
                        scale: 1.0,
                    },
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_UNIT_DISPLAYID,
                        display,
                    )])),
                    AppliedDisplay(Some(7)),
                    crate::creature_anim::AnimDriver::default(),
                ))
                .id()
        };
        let swapped = unit(&mut app, 8);
        let healed = unit(&mut app, 7);
        app.world_mut()
            .entity_mut(healed)
            .insert(benilla_world::rig_palette::RigStarved);
        rebuild(&mut app, swapped);
        app.update();
        for (e, what) in [(swapped, "the swap"), (healed, "the heal")] {
            let e = app.world().entity(e);
            assert!(
                !e.contains::<VisualAttached>(),
                "{what} tore the visual down"
            );
            assert!(
                !e.contains::<crate::creature_anim::AnimDriver>(),
                "{what} dropped the driver"
            );
            assert!(
                e.contains::<crate::creature_anim::CommittedSheath>(),
                "{what} kept the committed sheath state"
            );
        }
    }

    /// The update's rebuild of `unit` to the descriptor's display, as its display watcher
    /// announces it, at its stamp.
    fn rebuild(app: &mut App, unit: Entity) -> crate::lanes::Stamp {
        rebuild_to(app, unit, 8)
    }

    /// [`rebuild`] to the row `display_id`.
    fn rebuild_to(app: &mut App, unit: Entity, display_id: u32) -> crate::lanes::Stamp {
        let at = crate::lanes::stamp();
        app.world_mut()
            .resource_mut::<Messages<DisplayRebuilt>>()
            .write(DisplayRebuilt {
                entity: unit,
                at,
                display_id,
            });
        at
    }

    /// An app running the swap, and a unit built in display 7 whose descriptor now says 8.
    fn displayed_unit(attached: bool) -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.add_message::<DisplaySwapped>();
        app.add_message::<DisplayRebuilt>();
        app.add_message::<crate::creature_anim::SpellKitSound>();
        app.add_systems(Update, refresh_live_display);
        let unit = app
            .world_mut()
            .spawn((
                crate::net::Guid(0xB0B),
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: Some(7),
                    scale: 1.0,
                },
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_DISPLAYID,
                    8,
                )])),
                Transform::default(),
            ))
            .id();
        if attached {
            app.world_mut()
                .entity_mut(unit)
                .insert((VisualAttached, AppliedDisplay(Some(7))));
        }
        (app, unit)
    }

    /// `0x60abe0` rebuilds only when `0x60ae10` finds a new record set (`0x60abeb`): a display
    /// naming the same extra, model and sound rows keeps the body, so a new id alone swaps nothing.
    #[test]
    fn a_unit_swaps_only_on_the_updates_rebuild_not_on_a_new_id() {
        let (mut app, unit) = displayed_unit(true);
        app.update();
        assert!(
            app.world().entity(unit).contains::<VisualAttached>(),
            "a new id the rebuild's gate passed over keeps the body"
        );
        rebuild(&mut app, unit);
        app.update();
        let e = app.world().entity(unit);
        assert!(!e.contains::<VisualAttached>(), "the rebuild swaps it");
        assert_eq!(e.get::<NetEntity>().unwrap().display_id, Some(8));
    }

    /// The rebuild's loop `0x60ac10` stops the kit sounds it links (`0x61fedc`) with the rest:
    /// the swap hands the sound side the rebuild's stamp, to stop the hold loops rung before it.
    #[test]
    fn a_units_rebuild_hands_its_stamp_to_the_kit_sounds() {
        use crate::creature_anim::SpellKitSound;
        let (mut app, unit) = displayed_unit(true);
        let at = rebuild(&mut app, unit);
        app.update();
        let edges: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter_map(|ev| match ev {
                SpellKitSound::Rebuilt { entity, at } => Some((entity, at)),
                _ => None,
            })
            .collect();
        assert_eq!(edges, [(unit, at)]);
    }

    /// No watcher covers a game object's display id (`0x5f8820` registers flags, state, art kit and
    /// animation progress, GameObject block offsets `0xc`, `0x20`, `0x44`, `0x48`) or a corpse's
    /// (`0x5d5f60`: offsets `0x74`, `0x78`, its flags and dynamic flags): either keeps the model its
    /// create gave it on a new id.
    #[test]
    fn a_game_object_or_corpse_keeps_its_create_model_on_a_new_display_id() {
        // `GAMEOBJECT_DISPLAYID` (GameObject block offset `0x8`), `CORPSE_FIELD_DISPLAY_ID` (`0x18`).
        for (kind, display_field) in [(EntityKind::GameObject, 8), (EntityKind::Corpse, 12)] {
            let mut app = App::new();
            app.init_resource::<benilla_world::rig_palette::RigPalettes>();
            app.add_message::<DisplaySwapped>();
            app.add_message::<DisplayRebuilt>();
            app.add_message::<crate::creature_anim::SpellKitSound>();
            app.add_systems(Update, refresh_live_display);
            let object = app
                .world_mut()
                .spawn((
                    crate::net::Guid(0xB0B),
                    NetEntity {
                        kind,
                        display_id: Some(7),
                        scale: 1.0,
                    },
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                        display_field,
                        8,
                    )])),
                    Transform::default(),
                    VisualAttached,
                    AppliedDisplay(Some(7)),
                ))
                .id();
            app.update();
            let e = app.world().entity(object);
            assert!(e.contains::<VisualAttached>(), "{kind:?} keeps its body");
            assert_eq!(
                e.get::<NetEntity>().unwrap().display_id,
                Some(7),
                "{kind:?}"
            );
        }
    }

    /// The rebuild resolves its row at its watcher (`0x60afb0`), and a later packet's id naming
    /// the same records leaves it (`0x60ae10`): the body is the rebuilt row's, not the frame's
    /// last field's, built or not.
    #[test]
    fn a_rebuild_builds_the_row_it_resolved_not_the_frames_last_field() {
        for attached in [true, false] {
            let (mut app, unit) = displayed_unit(attached);
            rebuild_to(&mut app, unit, 9);
            app.update();
            assert_eq!(
                app.world().get::<NetEntity>(unit).unwrap().display_id,
                Some(9),
                "attached: {attached}"
            );
        }
    }

    /// The reference rebuilds the unit, built or not (`0x60abe0`): with no body yet only the
    /// teardown is moot, so the effects end, the kit sounds stop and the morph latch replays.
    #[test]
    fn a_unit_with_no_body_yet_rebuilds_short_of_the_teardown() {
        use crate::creature_anim::SpellKitSound;
        let (mut app, unit) = displayed_unit(false);
        let at = rebuild(&mut app, unit);
        app.update();
        let swaps: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<DisplaySwapped>>()
            .drain()
            .map(|s| (s.entity, s.at))
            .collect();
        assert_eq!(swaps, [(unit, at)], "the morph latch's replay edge");
        let stops: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter_map(|ev| match ev {
                SpellKitSound::Rebuilt { entity, at } => Some((entity, at)),
                _ => None,
            })
            .collect();
        assert_eq!(stops, [(unit, at)], "the kit sounds' stop");
    }

    /// A unit rebuilt before its visual attached builds the new display, not its create's.
    #[test]
    fn a_unit_rebuilt_before_its_visual_attached_builds_the_new_display() {
        let (mut app, unit) = displayed_unit(false);
        rebuild(&mut app, unit);
        app.update();
        assert_eq!(
            app.world().get::<NetEntity>(unit).unwrap().display_id,
            Some(8)
        );
    }

    #[test]
    fn a_torn_down_starved_unit_is_not_rebuilt() {
        let mut app = App::new();
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.add_systems(Update, heal_rig_starved);
        let unit = app
            .world_mut()
            .spawn((
                benilla_world::rig_palette::RigStarved,
                VisualAttached,
                benilla_world::model_fade::DespawnFade::default(),
                crate::net::Guid(0xB0B),
            ))
            .id();
        app.update();
        let e = app.world().entity(unit);
        assert!(
            e.contains::<VisualAttached>(),
            "a fading unit keeps its visual"
        );
        assert!(!e.contains::<super::super::equipment::Reattached>());
    }

    #[test]
    fn scale_ease_is_the_2s_cosine_smoothstep() {
        let w = |elapsed: f32| {
            let t = (elapsed / SCALE_EASE_SECS).min(1.0);
            0.5 - 0.5 * (std::f32::consts::PI * t).cos()
        };
        assert_eq!(w(0.0), 0.0);
        assert!((w(1.0) - 0.5).abs() < 1e-6); // cos(π/2) = 0: half-way in value at 1 s
        assert_eq!(w(2.0), 1.0);
        assert_eq!(w(3.0), 1.0); // clamped past the window
        assert!(w(0.5) < 0.25);
        assert!(w(1.5) > 0.75);
    }
}
