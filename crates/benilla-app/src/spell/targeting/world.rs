//! The world click's two commits, the legs of the click dispatcher `0x492ce0`. While targeting,
//! the pick flags (`0x481050`) come only from the word `0xcecac0`, so the word picks the leg:
//!
//! - terrain (`0x492c90` → `0x492580` → `BindLocation 0x6e60f0`): [`ClickCommits::ground`]
//! - object (`0x4925d0` → `SetSelection 0x493540` → `BindTarget 0x6e5b40`), whose GameObject,
//!   unit or corpse arm the picked object's type chooses: [`ClickCommits::object`]
//!
//! A location-only word yields pick flags 3, whose `& 0x7c == 0` disables the object pick, so an
//! AoE reticle clicks through a chest. The terrain and GameObject arms gate on nothing, not range,
//! validity or the lock: the server judges and its `SMSG_CAST_RESULT` is the refusal. The unit and
//! corpse arms run `BindTarget`'s relation and range checks ([`super::bind_target_unit`],
//! [`super::corpse::bind_target_corpse`]).

use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;

use crate::spell::cast_send::TargetedBind;
use crate::target::go_is_nearest;
#[cfg(test)]
use crate::target::{Hovered, HoveredObject};

use super::TargetingWants;

/// The left click's two commits on the press pick, the legs [`Self::ground`] and
/// [`Self::object`], after the click's select ([`crate::target::click::ClickSelect::select`]),
/// which reads the mode they clear.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ClickCommits<'w, 's> {
    /// The press's pick: the point the press ray hit (the reference's `+0x360`) and the object the
    /// gesture started on, read unchanged at the release.
    press: Res<'w, crate::target::PressPick>,
    checks: super::BindChecks<'w, 's>,
    ladder: crate::spell::CastLadder<'w, 's>,
}

impl ClickCommits<'_, '_> {
    /// The terrain leg (`0x492c90` → `0x492580`), a left click the press found no object under:
    /// bind the press's ground point and send, with no range check and no error path, then arm
    /// the pending cast and GCD and end the mode. A word without a location bit binds nothing and
    /// the mode stays: `BindLocation 0x6e60f0` signals (`0x6e615d`, ahead of its bound test) and
    /// returns 0, and the click falls to `OnWorldClick 0x5e0320`, which deselects; both are the
    /// select's, which runs first. No ground hit (sky) is the nothing leg (`0x492d30`), which
    /// never calls it.
    pub(crate) fn ground(&mut self) {
        let (press, ladder) = (&self.press, &mut self.ladder);
        if !ladder.ground.active() {
            return;
        }
        let Some(point) = press.occlusion.point else {
            // Sky: the nothing leg, no commit, the mode stays.
            return;
        };
        // An object the press picked takes the object leg instead (`0x481fb8`, [`Self::object`]);
        // the word's pick flags decide what it can pick.
        let hovered = &press.hovered;
        if hovered.target.is_some()
            || hovered.corpse.is_some()
            || hovered.refused
            || (ladder.ground.wants(TargetingWants::GameObject)
                && go_is_nearest(hovered, &press.object))
        {
            return;
        }
        let at = bevy_to_wow(point);
        // `BindLocation 0x6e60f0`: SOURCE (`0x20`) first, then DEST (`0x40`), from a word in
        // `TargetingWantsLocation 0x6e6320`.
        let Some((spell_id, commit, bound)) = ladder.ground.location_commit(at) else {
            debug!("ui_action: a terrain click binds nothing the word wants — the cursor stays");
            return;
        };
        debug!(
            "ui_action: ground cast {spell_id} committed at wow ({:.2}, {:.2}, {:.2}) as {bound:?}",
            at[0], at[1], at[2]
        );
        // `SendCast 0x6e54f0`: a thrown grenade commits as `CMSG_USE_ITEM` with the location block.
        ladder.commit_targeted(spell_id, commit, bound);
    }

    /// The object leg. A left-click on an object goes `0x492ce0` → `0x4925d0` → `SetSelection
    /// 0x493540`, whose first act while targeting is `BindTarget 0x6e5b40` and return, so the
    /// click never changes the player's target and never reaches the GameObject's unselectable
    /// check.
    ///
    /// `BindTarget` picks its arm by the clicked object's typemask. The GameObject arm, when a word
    /// in `0x4800` puts GameObjects in the pick (only those whose lock the spell passes,
    /// `0x6e62e0`, [`super::GoPickChecks`]) and one is the nearest hit ([`go_is_nearest`]), writes
    /// wire bit `TARGET_FLAG_GAMEOBJECT` (`0x800`), clears those `0x4800` word bits, parks the guid
    /// (`0xceac60`), and the zero word lets it call `SendCast 0x6e54f0`, with no gate before the
    /// send, not range nor the lock: the refusal is the server's `SMSG_CAST_RESULT`. The
    /// right-click path ([`crate::target::click`], `0x5f33e0`) does resolve the lock and can refuse
    /// locally. Otherwise the picked unit goes to the unit arm ([`super::bind_target_unit`]) and
    /// the picked corpse to the corpse arm ([`super::corpse::bind_target_corpse`]). A lock word has
    /// no unit bit, so it puts no unit in the pick and the click reaches what stands behind one
    /// ([`super::pick`]).
    pub(crate) fn object(&mut self) {
        let (hovered, hovered_object) = (self.press.hovered, self.press.object);
        let (checks, ladder) = (&self.checks, &mut self.ladder);
        if !ladder.ground.active() {
            return;
        }
        // The click's `SelectTarget` returns first for a charmed player (`0x49359c`), bind and all.
        if checks.player_is_charmed() {
            return;
        }
        // `TargetingWantsGameObject 0x6e62d0`: without it the pick holds no GameObject.
        if !(ladder.ground.wants(TargetingWants::GameObject)
            && go_is_nearest(&hovered, &hovered_object))
        {
            if let Some((entity, guid)) = hovered.target.zip(hovered.guid) {
                super::bind_target_unit(ladder, checks, entity, guid);
            } else if let Some((entity, guid)) = hovered.corpse.zip(hovered.corpse_guid) {
                super::corpse::bind_target_corpse(ladder, checks, entity, guid);
            }
            return;
        }
        let Some((spell_id, commit)) = ladder.ground.pending_for(TargetingWants::GameObject) else {
            return;
        };
        let Some(guid) = hovered_object.guid else {
            return;
        };
        debug!("ui_action: cast {spell_id} committed at gameobject {guid:#x}");
        // `CMSG_CAST_SPELL` mask `0x800` and the packed guid, or `CMSG_USE_ITEM` for a key.
        ladder.commit_targeted(spell_id, commit, TargetedBind::Object(guid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{ClientCommand, NetCommands};
    use bevy::ecs::system::SystemId;
    use crossbeam_channel::Receiver;

    const OPENING: u32 = 3365;
    const CHEST: u64 = 0xF110_000C_1F00_A3B2;
    /// An opener's lock word: `Targets 0x4000` plus implicit arm 23's `0x800`.
    const LOCK_WORD: u16 = 0x4800;

    /// The terrain leg as a left click's release runs it.
    fn commit_ground_cast_on_click(mut commits: ClickCommits) {
        commits.ground();
    }

    /// The object leg as a left click's release runs it.
    fn commit_object_cast_on_click(mut commits: ClickCommits) {
        commits.object();
    }

    /// The ladder's resources and the press latch; the packet's shape is tested in
    /// `benilla-protocol`.
    fn fixture() -> (World, Receiver<ClientCommand>, SystemId) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<crate::items::Items>();
        world.init_resource::<crate::net::GuidIndex>();
        world.insert_resource(crate::net::Reputations::default());
        world.init_resource::<crate::spell::PendingCast>();
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::Cooldowns>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<crate::ui_cast::CastReports>();
        world.init_resource::<crate::ui_action::UiErrorKeys>();
        world.init_resource::<crate::spell::AutoRepeatActive>();
        world.init_resource::<crate::creature_anim::AttackStopInFlight>();
        world.init_resource::<crate::creature_anim::UnitEdits>();
        world.init_resource::<bevy::ecs::message::Messages<crate::player::StandStateRequest>>();
        world.init_resource::<crate::ui_tradeskill::TradeSkillOpens>();
        world.init_resource::<super::super::SpellTargeting>();
        world.init_resource::<crate::spell::HeldForPick>();
        world.init_resource::<Messages<crate::creature_anim::SheathRequest>>();
        // The commit legs read the press latch, not the live hover.
        world.init_resource::<crate::target::PressPick>();
        let id = world.register_system(commit_object_cast_on_click);
        (world, rx, id)
    }

    /// Put a GameObject in the press latch at `distance`, nearer than any unit.
    fn hover_go(world: &mut World, distance: f32) {
        world.resource_mut::<crate::target::PressPick>().object = HoveredObject {
            target: Some(Entity::from_raw_u32(1).unwrap()),
            guid: Some(CHEST),
            distance,
            halo: false,
        };
    }

    fn click(world: &mut World, id: SystemId) {
        world.run_system(id).expect("the object commit runs");
    }

    /// `BindLocation 0x6e60f0`: the standing word alone binds the point to SOURCE (`Targets 0x20`,
    /// spell 265) or DEST (`Targets 0x40`, Blizzard).
    #[test]
    fn the_terrain_click_binds_source_or_dest_by_the_standing_word() {
        const BLIZZARD: u32 = 10;
        const AREA_DEATH: u32 = 265;
        let commit = crate::spell::cast_send::CastCommit::Spell;

        let ground = |world: &mut World| {
            world.resource_mut::<crate::target::PressPick>().occlusion =
                crate::target::PickOcclusion {
                    distance: 5.0,
                    point: Some(Vec3::new(1.0, 2.0, 3.0)),
                    ray: None,
                };
        };
        let run = |world: &mut World, id: SystemId| {
            world.run_system(id).expect("the ground commit runs");
        };

        // DEST word: the dest opcode.
        let (mut world, rx, _) = fixture();
        let id = world.register_system(commit_ground_cast_on_click);
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(BLIZZARD, commit, 0x0040);
        ground(&mut world);
        run(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellAtDest {
                spell_id: BLIZZARD,
                ..
            })
        ));

        // SOURCE word: the source opcode, from the identical click.
        let (mut world, rx, _) = fixture();
        let id = world.register_system(commit_ground_cast_on_click);
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(AREA_DEATH, commit, 0x0020);
        ground(&mut world);
        run(&mut world, id);
        let sent = rx.try_recv().expect("a source word still commits");
        assert!(
            matches!(
                sent,
                ClientCommand::CastSpellAtSource {
                    spell_id: AREA_DEATH,
                    ..
                }
            ),
            "a 0x20 word binds the SOURCE slot, not the dest: {sent:?}"
        );
        assert!(
            !world.resource::<super::super::SpellTargeting>().active(),
            "and the commit clears the one word"
        );

        // Both bits: SOURCE wins. No 1.12 spell carries both; only the precedence is built.
        let (mut world, rx, _) = fixture();
        let id = world.register_system(commit_ground_cast_on_click);
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(AREA_DEATH, commit, 0x0060);
        ground(&mut world);
        run(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellAtSource { .. })
        ));
    }

    /// A unit word's terrain click binds nothing here: it sends nothing and keeps the cursor, and
    /// its `BindLocation` signal (`0x6e615d`) and the deselect it falls to are the select's
    /// ([`crate::target::click::ClickSelect::cursor_leg`], then
    /// [`crate::target::click::ClickSelect::select`]), so the commit adds no pair; a sky click (the
    /// nothing leg) and a click on a unit the press picked (the object leg) never reach it.
    #[test]
    fn a_terrain_click_that_binds_nothing_leaves_the_rest_to_the_select() {
        const HEAL: u32 = 2050;
        let commit = crate::spell::cast_send::CastCommit::Spell;
        let changes = |world: &mut World| {
            let reports = world.resource_mut::<crate::ui_cast::CastReports>().take();
            reports
                .iter()
                .filter(|r| matches!(r, crate::ui_cast::CastReport::Changed))
                .count()
        };
        for (label, point, unit) in [
            ("terrain", Some(Vec3::new(1.0, 2.0, 3.0)), false),
            ("sky", None, false),
            ("a unit", Some(Vec3::new(1.0, 2.0, 3.0)), true),
        ] {
            let (mut world, rx, _) = fixture();
            let id = world.register_system(commit_ground_cast_on_click);
            world
                .resource_mut::<super::super::SpellTargeting>()
                .enter(HEAL, commit, 0x0002);
            let mut press = world.resource_mut::<crate::target::PressPick>();
            press.occlusion = crate::target::PickOcclusion {
                distance: 5.0,
                point,
                ray: None,
            };
            if unit {
                press.hovered = Hovered {
                    target: Some(Entity::from_raw_u32(2).unwrap()),
                    guid: Some(0xF130_0000_0000_0001),
                    distance: 5.0,
                    ..Hovered::default()
                };
            }
            world.run_system(id).expect("the ground commit runs");
            assert_eq!(changes(&mut world), 0, "{label}");
            assert!(rx.try_recv().is_err(), "{label}: nothing sent");
            assert!(
                world.resource::<super::super::SpellTargeting>().active(),
                "{label}: the cursor stays"
            );
        }
    }

    /// A lock word, a chest under the cursor, one click: the cast at the chest, the mode ended.
    #[test]
    fn a_click_on_a_hovered_gameobject_commits_the_lock_cast() {
        let (mut world, rx, id) = fixture();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            OPENING,
            crate::spell::cast_send::CastCommit::Spell,
            LOCK_WORD,
        );
        hover_go(&mut world, 5.0);

        click(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellGameObject {
                spell_id: OPENING,
                go_guid: CHEST,
            })
        ));
        assert!(
            !world.resource::<super::super::SpellTargeting>().active(),
            "the commit clears the one word"
        );
    }

    /// A unit word waits for a valid unit click and sends that unit in the ordinary
    /// `TARGET_FLAG_UNIT` spell shape. An assist word does not bind a neutral unit.
    #[test]
    fn a_click_on_a_hovered_unit_commits_the_hand_cursor_cast() {
        const HEAL: u32 = 2050;
        const ALLY: u64 = 0xF130_0000_0000_0001;
        let (mut world, rx, id) = fixture();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            HEAL,
            crate::spell::cast_send::CastCommit::Spell,
            0x0002,
        );
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(Entity::from_raw_u32(1).unwrap()),
            guid: Some(ALLY),
            distance: 5.0,
            ..Hovered::default()
        };
        click(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEAL,
                target: Some(ALLY),
            })
        ));
        assert!(
            !world.resource::<super::super::SpellTargeting>().active(),
            "the unit bind clears the hand cursor"
        );

        // With no faction catalog the target's reaction is neutral (3): an ASSIST word must stay
        // armed and send nothing, exactly as when that unit was selected before the cast.
        let (mut world, rx, id) = fixture();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            HEAL,
            crate::spell::cast_send::CastCommit::Spell,
            0x0100,
        );
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(Entity::from_raw_u32(1).unwrap()),
            guid: Some(ALLY),
            distance: 5.0,
            ..Hovered::default()
        };
        click(&mut world, id);
        assert!(
            rx.try_recv().is_err(),
            "a neutral unit must not receive the heal"
        );
        assert!(
            world.resource::<super::super::SpellTargeting>().active(),
            "an invalid unit click leaves the targeting word standing"
        );

        // A unit word puts no GameObject in the pick, so a chest nearer than the unit is no
        // obstacle: the unit arm still binds.
        let (mut world, rx, id) = fixture();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            HEAL,
            crate::spell::cast_send::CastCommit::Spell,
            0x0002,
        );
        hover_go(&mut world, 2.0);
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(Entity::from_raw_u32(1).unwrap()),
            guid: Some(ALLY),
            distance: 5.0,
            ..Hovered::default()
        };
        click(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEAL,
                target: Some(ALLY),
            })
        ));
    }

    /// `BindTarget`'s range leg (`6e6063`): a unit the relation checks accept but out of the
    /// spell's range raises "Out of range." and the cursor stays armed; a click in range commits.
    /// Row 5 is 0 to 30 yd, padded by both 1.5 combat reaches to 33.
    #[test]
    fn an_out_of_range_unit_click_raises_and_keeps_the_cursor() {
        use std::collections::HashMap;
        const HEAL: u32 = 2050;
        const ALLY: u64 = 0xF130_0000_0000_0001;
        let (mut world, rx, id) = fixture();
        let mut spells = crate::ui_action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([(
            HEAL,
            benilla_formats::SpellDisplay {
                range_index: 5,
                ..Default::default()
            },
        )]));
        spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(HashMap::from([(
            5,
            benilla_formats::SpellRange {
                min: 0.0,
                max: 30.0,
                flags: 0,
            },
        )]));
        world.insert_resource(spells);
        world.spawn((crate::net::SelfPlayer, Transform::default()));
        let ally = world
            .spawn((
                Transform::from_translation(Vec3::new(40.0, 0.0, 0.0)),
                GlobalTransform::from_translation(Vec3::new(40.0, 0.0, 0.0)),
            ))
            .id();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            HEAL,
            crate::spell::cast_send::CastCommit::Spell,
            0x0002,
        );
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(ally),
            guid: Some(ALLY),
            distance: 5.0,
            ..Hovered::default()
        };

        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "out of range sends nothing");
        assert_eq!(
            world
                .resource_mut::<crate::ui_cast::CastReports>()
                .take_refusals(),
            vec![crate::ui_action::CastFail::local(HEAL, 0x59)],
            "\"Out of range.\""
        );
        assert!(
            world.resource::<super::super::SpellTargeting>().active(),
            "the cursor stays armed"
        );

        world.entity_mut(ally).insert((
            Transform::from_translation(Vec3::new(10.0, 0.0, 0.0)),
            GlobalTransform::from_translation(Vec3::new(10.0, 0.0, 0.0)),
        ));
        click(&mut world, id);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEAL,
                target: Some(ALLY),
            })
        ));
        assert!(world
            .resource::<crate::ui_cast::CastReports>()
            .refusals()
            .is_empty());
        assert!(!world.resource::<super::super::SpellTargeting>().active());
    }

    /// `BindTarget`'s corpse arm from a world click on a released player's corpse: the ally bit on
    /// a friend's corpse commits with `0x8000` and the corpse guid, the enemy bit on a hostile one
    /// with `0x200`; bones, a hostile corpse under the ally bit and a word the bit does not empty
    /// wait silently; out of range raises "Out of range." and waits. An item's corpse cast (Goblin
    /// Jumper Cables) commits as `CMSG_USE_ITEM` with the same block.
    #[test]
    fn a_click_on_a_released_corpse_binds_the_corpse_arm() {
        use super::super::corpse_fixture as fx;
        use benilla_protocol::messages::{CorpseTarget, UseItemTarget};
        let commit = crate::spell::cast_send::CastCommit::Spell;

        let clicked = |word: u16,
                       commit: crate::spell::cast_send::CastCommit,
                       corpse: crate::net::ObjectStore,
                       distance: f32| {
            let (mut world, rx, id) = fixture();
            world.insert_resource(fx::spells());
            world.insert_resource(fx::factions());
            world.spawn((
                crate::net::SelfPlayer,
                Transform::default(),
                fx::caster(1.5),
            ));
            let body = world
                .spawn((
                    Transform::from_translation(Vec3::new(distance, 0.0, 0.0)),
                    GlobalTransform::from_translation(Vec3::new(distance, 0.0, 0.0)),
                    corpse,
                ))
                .id();
            world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
                corpse: Some(body),
                corpse_guid: Some(fx::CORPSE),
                distance: 5.0,
                ..Hovered::default()
            };
            world.resource_mut::<super::super::SpellTargeting>().enter(
                fx::RESURRECTION,
                commit,
                word,
            );
            click(&mut world, id);
            let sent = rx.try_recv().ok();
            let errors = world
                .resource_mut::<crate::ui_cast::CastReports>()
                .take_refusals();
            let armed = world.resource::<super::super::SpellTargeting>().active();
            (sent, errors, armed)
        };
        let friend = || fx::corpse(fx::HUMAN, false);
        let foe = || fx::corpse(fx::ORC, false);

        let (sent, errors, armed) = clicked(0x8000, commit, friend(), 10.0);
        assert!(
            matches!(
                sent,
                Some(ClientCommand::CastSpellCorpse {
                    spell_id: fx::RESURRECTION,
                    target: CorpseTarget::Ally,
                    corpse_guid: fx::CORPSE,
                })
            ),
            "{sent:?}"
        );
        assert!(errors.is_empty() && !armed, "the bind ends the cursor");

        let (sent, _, _) = clicked(0x0200, commit, foe(), 10.0);
        assert!(matches!(
            sent,
            Some(ClientCommand::CastSpellCorpse {
                target: CorpseTarget::Enemy,
                ..
            })
        ));

        // Silent refusals: nothing sent, no error, the cursor still up (`6e6026`).
        for (word, corpse, what) in [
            (0x8000, fx::corpse(fx::HUMAN, true), "bones"),
            (0x8000, foe(), "a hostile corpse under the ally bit"),
            (0x8002, friend(), "a word the corpse bit does not empty"),
            (0x0002, friend(), "a word with no corpse bit"),
        ] {
            let (sent, errors, armed) = clicked(word, commit, corpse, 10.0);
            assert!(sent.is_none() && errors.is_empty() && armed, "{what}");
        }

        // Out of range (30 + 2 × 1.5 = 33): "Out of range." and the cursor stays.
        let (sent, errors, armed) = clicked(0x8000, commit, friend(), 40.0);
        assert!(sent.is_none() && armed);
        assert_eq!(
            errors,
            vec![crate::ui_action::CastFail::local(fx::RESURRECTION, 0x59)]
        );

        // An item's cast: the same corpse block under `CMSG_USE_ITEM`.
        let cables = crate::spell::cast_send::CastCommit::Item {
            bag_index: 255,
            slot: 24,
            entry: 7148,
            guid: None,
            spell_index: 0,
            on_object: None,
        };
        let (sent, _, _) = clicked(0x8000, cables, friend(), 10.0);
        assert!(
            matches!(
                sent,
                Some(ClientCommand::UseItem {
                    target: UseItemTarget::Corpse(CorpseTarget::Ally, fx::CORPSE),
                    ..
                })
            ),
            "{sent:?}"
        );
    }

    /// The unit [`held_clicks`] binds.
    const HELD_UNIT: u64 = 0xF130_0000_0000_0001;

    /// Under `0x8002`, a click on a friend's corpse and one on a live unit, both in range, the
    /// corpse first or the unit: what the first sent, the word it left, and what the second sent.
    fn held_clicks(
        corpse_first: bool,
    ) -> (Option<ClientCommand>, Option<u16>, Option<ClientCommand>) {
        use super::super::corpse_fixture as fx;
        let at = |x: f32| {
            (
                Transform::from_translation(Vec3::new(x, 0.0, 0.0)),
                GlobalTransform::from_translation(Vec3::new(x, 0.0, 0.0)),
            )
        };
        let (mut world, rx, id) = fixture();
        world.insert_resource(fx::spells());
        world.insert_resource(fx::factions());
        world.spawn((
            crate::net::SelfPlayer,
            Transform::default(),
            fx::caster(1.5),
        ));
        let body = world.spawn((at(10.0), fx::corpse(fx::HUMAN, false))).id();
        let unit = world.spawn(at(10.0)).id();
        world.resource_mut::<super::super::SpellTargeting>().enter(
            fx::RESURRECTION,
            crate::spell::cast_send::CastCommit::Spell,
            0x8002,
        );
        let corpse = Hovered {
            corpse: Some(body),
            corpse_guid: Some(fx::CORPSE),
            distance: 5.0,
            ..Hovered::default()
        };
        let unit = Hovered {
            target: Some(unit),
            guid: Some(HELD_UNIT),
            distance: 5.0,
            ..Hovered::default()
        };
        let (first, second) = if corpse_first {
            (corpse, unit)
        } else {
            (unit, corpse)
        };
        world.resource_mut::<crate::target::PressPick>().hovered = first;
        click(&mut world, id);
        let first_sent = rx.try_recv().ok();
        let word = world
            .resource::<super::super::SpellTargeting>()
            .pending()
            .map(|(_, _, word)| word);
        world.resource_mut::<crate::target::PressPick>().hovered = second;
        click(&mut world, id);
        (first_sent, word, rx.try_recv().ok())
    }

    /// Whether `sent` is the cast at `object` under the gathered mask `0x8002`.
    fn sent_held(sent: &Option<ClientCommand>, object: u64) -> bool {
        use benilla_protocol::messages::{HeldTargets, UseItemTarget};
        matches!(
            sent,
            Some(ClientCommand::CastSpellTargets {
                spell_id: super::super::corpse_fixture::RESURRECTION,
                target,
            }) if *target == UseItemTarget::Held(HeldTargets {
                mask: 0x8002,
                object,
                ..Default::default()
            })
        )
    }

    /// The corpse arm holds a word its bit does not empty, as the unit arm does (`0x6e5fda`,
    /// `0x6e60c1`): nothing sent, the corpse's bit cleared, and the unit after it sends both bits.
    #[test]
    fn a_corpse_holds_a_word_its_bit_does_not_empty() {
        let (first, word, second) = held_clicks(true);
        assert!(first.is_none(), "the corpse holds: {first:?}");
        assert_eq!(word, Some(0x0002), "its bit cleared");
        assert!(sent_held(&second, HELD_UNIT), "{second:?}");
    }

    /// A held spell's send writes every bit the record's mask gathered, with the last object bound
    /// (`0x6e5e13`, `0x6e5fc7`, `0x7e4e10`): a unit that held `0x8002` on its `0x2` arm, then a
    /// friend's corpse, goes out as `0x8002` at the corpse.
    #[test]
    fn a_held_word_sends_the_mask_its_binds_gathered() {
        let (first, word, second) = held_clicks(false);
        assert!(first.is_none(), "the unit holds: {first:?}");
        assert_eq!(word, Some(0x8000));
        assert!(
            sent_held(&second, super::super::corpse_fixture::CORPSE),
            "{second:?}"
        );
    }

    /// Every way the object click must not commit.
    #[test]
    fn the_object_commit_holds_its_fire() {
        let commit = crate::spell::cast_send::CastCommit::Spell;

        // (a) Nothing armed: the click binds nothing.
        let (mut world, rx, id) = fixture();
        hover_go(&mut world, 5.0);
        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "idle binds nothing");

        // (b) A poison's bare ITEM word: `0x10 & 0x4800 == 0`, nothing binds, the cursor stays.
        let (mut world, rx, id) = fixture();
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(8679, commit, 0x0010);
        hover_go(&mut world, 5.0);
        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "a poison has no world leg");
        assert!(
            world.resource::<super::super::SpellTargeting>().active(),
            "and the cursor survives the click it cannot consume"
        );

        // (c) Nothing hovered: `BindTarget` is never reached.
        let (mut world, rx, id) = fixture();
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(OPENING, commit, LOCK_WORD);
        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "no object, no bind");
        assert!(world.resource::<super::super::SpellTargeting>().active());

        // (d) A unit is nearer than the GameObject: every unit arm of `0x6e5b40` tests a bit this
        // word lacks, so nothing is written.
        let (mut world, rx, id) = fixture();
        world
            .resource_mut::<super::super::SpellTargeting>()
            .enter(OPENING, commit, LOCK_WORD);
        hover_go(&mut world, 9.0);
        world.resource_mut::<crate::target::PressPick>().hovered = Hovered {
            target: Some(Entity::from_raw_u32(2).unwrap()),
            guid: Some(0x1234),
            distance: 4.0,
            ..Hovered::default()
        };
        click(&mut world, id);
        assert!(rx.try_recv().is_err(), "a unit in front of the chest wins");
        assert!(world.resource::<super::super::SpellTargeting>().active());
    }
}
