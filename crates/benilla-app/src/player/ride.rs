//! Riding a transport (boat, zeppelin, tram). [`carry`] recomposes the rider from the deck's pose
//! before any input integrates; [`update_attachment`] decides after the mover whether we are still
//! aboard, re-snapshots the deck-local pose and writes the `ride` trace tag.

use bevy::prelude::*;

use super::{wrap_pi, FlyCam, Player, PlayerRide, TransportQuery};

/// Recomposes the rider from the deck's this-frame pose.
pub(super) fn carry(
    player: &mut Player,
    cam: &mut FlyCam,
    transports: &TransportQuery,
    index: &crate::net::GuidIndex,
    world: Option<&benilla_world::collision::WorldCollision<'_, '_>>,
) {
    // The transport tick runs on the Net→Input edge, so the deck pose is this frame's; a
    // streamed-out boat detaches into a fall. The yaw delta goes to aim, body and camera alike, on
    // top of this frame's mouse-look, as the reference's camera rides the transport-local rig: a
    // deck turn must reach neither the body chase, whose steps latch the turn-in-place shuffle,
    // nor `seat_camera`'s look-session gate.
    let Some((entity, local_pos, placed, boat_yaw)) = player
        .ride
        .as_ref()
        .map(|r| (r.entity, r.local_pos, r.placed, r.boat_yaw))
    else {
        return;
    };
    match transports.get(entity) {
        Ok((boat, _, _, _, transport)) => {
            let mut world_pos = boat.translation + boat.rotation * local_pos;
            // The carrier push (`0x6343b0`), which a lift's tick runs on each mover it carries and
            // a ship's does not ([`crate::transport::Transport::sweeps_riders`]): the rider swept
            // to where the deck takes it, against the world without its game objects. A placed
            // rider that meets something stops there, starts a fall (`0x7c61c0`) and leaves the
            // transport (`0x617100(0, 0)`).
            let mut pushed_off = false;
            if let (Some(world), true, true) = (world, placed, transport.sweeps_riders()) {
                let from = player.pos;
                if let Some(t) = super::mover::carrier_push(player, world, from, world_pos) {
                    let want = (world_pos - from).length();
                    world_pos = from + (world_pos - from).normalize_or_zero() * t;
                    pushed_off = true;
                    benilla_assets::trace::line(
                        "ride",
                        &format!(
                            "carrier push: stopped after {t:.3} of {want:.3} yd at {:?}, off the transport",
                            benilla_assets::coords::bevy_to_wow(world_pos)
                        ),
                    );
                }
            }
            let yaw_now = boat.rotation.to_euler(EulerRot::YXZ).0;
            let mut dyaw = yaw_now - boat_yaw;
            // `to_euler` wraps to (−π, π]; a boat crossing that seam reads as a ±2π hop.
            dyaw = (dyaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                - std::f32::consts::PI;
            player.carry_to(world_pos);
            player.face_yaw = wrap_pi(player.face_yaw + dyaw);
            player.model_yaw = wrap_pi(player.model_yaw + dyaw);
            cam.yaw = wrap_pi(cam.yaw + dyaw);
            if pushed_off {
                super::mover::start_reference_fall(player, 0.0, 0, player.pos.y);
                player.vel_y = 0.0;
                player.ride = None;
            } else if let Some(r) = player.ride.as_mut() {
                r.boat_yaw = yaw_now;
                r.placed = true;
            }
        }
        // Seated from our create on a transport whose path is not built yet: held where the seat
        // put us until it ticks. Its object gone, deactivation has taken us off (`0x5f4fb0`).
        Err(_) if !placed && player.ride.as_ref().is_some_and(|r| held(r, index)) => {}
        Err(_) => player.ride = None,
    }
}

impl Player {
    /// Moves the rider to its deck-carried `world` feet, and the arc's launch height with it: a
    /// rider's fall start `+0x7c` lives in the transport's frame (`0x7c6620` maps it at board and
    /// leave), where the fall height (`0x7c60c0`) and FALLINGFAR (`0x633240`) measure it. A deck
    /// pose is yaw-only, so the launch height moves by the feet's own vertical carry.
    pub(super) fn carry_to(&mut self, world: Vec3) {
        self.fall_start_y += world.y - self.pos.y;
        self.pos = world;
    }
}

/// Whether the object of the transport the ride names is still held: one deactivated takes its
/// passengers off, the active mover starting a fall (`0x5f4fb0` → `0x617ac0`, `0x617100(0, 0)`).
fn held(ride: &PlayerRide, index: &crate::net::GuidIndex) -> bool {
    index.0.get(&ride.guid) == Some(&ride.entity)
}

/// Whether the rider's feet lie inside the transport it rides (`0x630ba0`): the point in the
/// transport's frame, as the reference keeps the mover (`0x6173d5` passes `[mover+0x10]`), against
/// its [`crate::transport::TransportVolume`]. A transport held but not yet armed has no world
/// entity, which answers inside (`0x5f55c8`); one whose model has not loaded holds no one
/// (`0x670a70`), nor one whose object is gone.
fn aboard(player: &Player, transports: &TransportQuery, index: &crate::net::GuidIndex) -> bool {
    let Some(ride) = player.ride.as_ref() else {
        return false;
    };
    match transports.get(ride.entity) {
        Err(_) => held(ride, index),
        Ok((boat, _, _, Some(volume), _)) => {
            let local = boat.compute_affine().inverse().transform_point3(player.pos);
            volume.contains(benilla_assets::coords::bevy_to_wow(local))
        }
        Ok(_) => false,
    }
}

/// Attaches or detaches against this frame's walkable support, then re-snapshots the deck-local
/// pose. `ground` is the mover's resolved support ([`super::mover::Outcome::ground`]). A support
/// that is no transport detaches only once the feet leave the ridden transport's volume
/// (`0x6173b0`).
pub(super) fn update_attachment(
    player: &mut Player,
    transports: &TransportQuery,
    index: &crate::net::GuidIndex,
    child_of: &Query<&ChildOf>,
    ground: Option<Entity>,
    grounded: bool,
    swimming: bool,
) {
    // Attach on a transport's hull or a deck prop's collider child, found up the parent chain;
    // detach on world geometry or in water. Airborne keeps the attachment, so a jump above the
    // deck is deck-frame ballistics.
    let owning_transport = |mut e: Entity| {
        for _ in 0..4 {
            if let Ok((t, g, ..)) = transports.get(e) {
                return Some((e, t, g));
            }
            e = child_of.get(e).ok()?.parent();
        }
        None
    };
    if swimming {
        if player.ride.take().is_some() {
            info!("transport: deboard (entered the water)");
        }
    } else if grounded {
        match ground.and_then(owning_transport) {
            Some((entity, _, guid)) => {
                if player.ride.as_ref().map(|r| r.entity) != Some(entity) {
                    info!("transport: board {:#x} (support is its deck)", guid.0);
                }
                player.ride = Some(PlayerRide {
                    entity,
                    guid: guid.0,
                    local_pos: Vec3::ZERO, // filled by the snapshot just below
                    boat_yaw: 0.0,
                    placed: true,
                });
            }
            // 0x6173b0 with no transport for the support: the ride holds while `0x630ba0` finds
            // the feet, in the transport's frame, inside it.
            None if aboard(player, transports, index) => {}
            None => {
                if player.ride.take().is_some() {
                    info!("transport: deboard (support is world geometry)");
                }
            }
        }
    }
    let feet = player.pos;
    // The `ride` trace (`WOW_MOVE_TRACE_TAGS=ride`): the deck-relative path, which no other
    // instrument records, a line a frame while attached.
    if benilla_assets::trace::enabled_for("ride") {
        let boat_pose = player
            .ride
            .as_ref()
            .and_then(|r| transports.get(r.entity).ok())
            .map(|(t, _, aabb, _, _)| {
                (
                    t.translation,
                    t.rotation.to_euler(EulerRot::YXZ).0,
                    aabb.copied(),
                )
            });
        if let (Some(ride), Some((bpos, byaw, baabb))) = (player.ride.as_ref(), boat_pose) {
            let local = Quat::from_euler(EulerRot::YXZ, byaw, 0.0, 0.0)
                .inverse()
                .mul_vec3(feet - bpos);
            // The deck's broad-phase box, which the mover probes' candidate query tests, trails the
            // deck by a frame: avian refreshes it in `FixedPostUpdate`, before `tick_transports`
            // moves the deck in `Update`. A positive `gap` hides the deck from the down-probe.
            let aabb_col = match baabb {
                Some(a) => format!(
                    " | aabbY[{:8.2},{:8.2}] gap{:+7.2}",
                    a.min.y,
                    a.max.y,
                    a.min.y - feet.y,
                ),
                None => " | aabbY[  absent]".to_string(),
            };
            benilla_assets::trace::line(
                "ride",
                &format!(
                    "on {:#x} deck({:8.2},{:7.2},{:8.2}) yaw{:+.3} | feet({:8.2},{:7.2},{:8.2}) \
                     local({:7.2},{:6.2},{:7.2}) | grounded={} support={} vy={:+6.2}{}",
                    ride.guid,
                    bpos.x,
                    bpos.y,
                    bpos.z,
                    byaw,
                    feet.x,
                    feet.y,
                    feet.z,
                    local.x,
                    local.y,
                    local.z,
                    grounded as u8,
                    match ground.and_then(owning_transport) {
                        Some(_) => "deck",
                        None if ground.is_some() => "world",
                        None => "NONE",
                    },
                    player.vel_y,
                    aabb_col,
                ),
            );
        } else if !swimming {
            // Not riding: a line only when standing on a transport, a missed attach.
            if let Some((_, _, guid)) = ground.and_then(owning_transport) {
                benilla_assets::trace::line(
                    "ride",
                    &format!(
                        "OFF but standing on {:#x} at ({:8.2},{:7.2},{:8.2}) grounded={}",
                        guid.0, feet.x, feet.y, feet.z, grounded as u8
                    ),
                );
            }
        }
    }
    if let Some(ride) = player.ride.as_mut() {
        if let Ok((boat, ..)) = transports.get(ride.entity) {
            ride.local_pos = boat.compute_affine().inverse().transform_point3(feet);
            ride.boat_yaw = boat.rotation.to_euler(EulerRot::YXZ).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mover::fall_step;
    use super::super::{GRAVITY, JUMP_SPEED, TERMINAL_VELOCITY};
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// A rider on a deck at the origin facing +x, its volume a box 10 yd long, 4 wide and 6
    /// high, standing at `feet` (WoW axes, the deck's frame) on world geometry: whether the ride
    /// holds.
    fn holds_on_world_ground(
        feet: [f32; 3],
        volume: Option<crate::transport::TransportVolume>,
    ) -> bool {
        let mut world = World::new();
        let mut deck = world.spawn((
            Transform::default(),
            crate::net::Guid(0xF120_0000_0000_0001),
            crate::transport::Transport::parked_for_test(),
        ));
        if let Some(v) = volume {
            deck.insert(v);
        }
        let deck = deck.id();
        let ground = world.spawn_empty().id();
        let mut player = Player {
            pos: benilla_assets::coords::wow_to_bevy(feet),
            ride: Some(PlayerRide {
                entity: deck,
                guid: 0xF120_0000_0000_0001,
                local_pos: Vec3::ZERO,
                boat_yaw: 0.0,
                placed: true,
            }),
            ..Default::default()
        };
        let index = crate::net::GuidIndex([(0xF120_0000_0000_0001, deck)].into_iter().collect());
        world
            .run_system_once(
                move |transports: TransportQuery, child_of: Query<&ChildOf>| {
                    update_attachment(
                        &mut player,
                        &transports,
                        &index,
                        &child_of,
                        Some(ground),
                        true,
                        false,
                    );
                    player.ride.is_some()
                },
            )
            .expect("runs")
    }

    /// `0x6173b0`: landing on anything that is no transport keeps the ride while `0x630ba0` finds
    /// the feet inside the transport, and ends it once they leave.
    #[test]
    fn a_landing_inside_the_transport_keeps_the_ride() {
        let hull = || {
            Some(crate::transport::TransportVolume::Box(
                [-5.0, -2.0, 0.0],
                [5.0, 2.0, 6.0],
            ))
        };
        assert!(
            holds_on_world_ground([3.0, 1.0, 0.5], hull()),
            "inside the hull"
        );
        assert!(
            !holds_on_world_ground([3.0, 4.0, 0.5], hull()),
            "over the side"
        );
        assert!(
            !holds_on_world_ground([0.0, 0.0, 0.5], None),
            "a hull whose model has not loaded holds no one"
        );
    }

    /// A ride seated from our create on a transport that has not armed, its object held or gone:
    /// whether it outlives a landing on world geometry, and then a carry.
    fn unarmed_seat(held: bool) -> (bool, bool) {
        const DECK: u64 = 0xF120_0000_0000_0001;
        let mut world = World::new();
        let deck = world
            .spawn((Transform::default(), crate::net::Guid(DECK)))
            .id();
        let ground = world.spawn_empty().id();
        let seated = || Player {
            ride: Some(PlayerRide {
                entity: deck,
                guid: DECK,
                local_pos: Vec3::ZERO,
                boat_yaw: 0.0,
                placed: false,
            }),
            ..Default::default()
        };
        let index = crate::net::GuidIndex(held.then_some((DECK, deck)).into_iter().collect());
        let (mut landed, mut carried) = (seated(), seated());
        world
            .run_system_once(
                move |transports: TransportQuery, child_of: Query<&ChildOf>| {
                    update_attachment(
                        &mut landed,
                        &transports,
                        &index,
                        &child_of,
                        Some(ground),
                        true,
                        false,
                    );
                    let mut cam = FlyCam {
                        yaw: 0.0,
                        pitch: 0.0,
                        speed: 0.0,
                    };
                    carry(&mut carried, &mut cam, &transports, &index, None);
                    (landed.ride.is_some(), carried.ride.is_some())
                },
            )
            .expect("runs")
    }

    /// `0x5f55c8`: a transport with no world entity yet, its record not in, answers inside, so a
    /// ride seated from our create holds until it arms. One whose object is gone ends the seat, as
    /// deactivation takes each passenger off and starts its fall (`0x5f4fb0` → `0x617ac0`,
    /// `0x617100(0, 0)`).
    #[test]
    fn a_seat_holds_for_its_transport_until_the_transport_is_gone() {
        assert_eq!(unarmed_seat(true), (true, true), "no world entity yet");
        assert_eq!(unarmed_seat(false), (false, false), "gone");
    }

    /// A rider seated `seat_x` yd along +x on a deck at the origin, radius 0.3, carried by
    /// `transport` to deck x = `deck_to` toward a wall at x = 2 that faces it; `object` makes the
    /// wall a game object's mesh. The rider as the carry left it.
    fn carried_toward_a_wall(
        transport: crate::transport::Transport,
        object: bool,
        seat_x: f32,
        deck_to: f32,
    ) -> Player {
        use avian3d::prelude::*;
        const DECK: u64 = 0xF120_0000_0000_0002;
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
        let (x, w) = (2.0, 3.0);
        let verts = vec![
            Vec3::new(x, 0.0, -w),
            Vec3::new(x, 5.0, -w),
            Vec3::new(x, 5.0, w),
            Vec3::new(x, 0.0, w),
        ];
        let mut wall = app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(verts, vec![[0, 2, 1], [0, 3, 2]]),
            Transform::default(),
        ));
        if object {
            wall.insert(benilla_world::collision::ObjectHull);
        }
        let deck = app
            .world_mut()
            .spawn((Transform::default(), crate::net::Guid(DECK), transport))
            .id();
        app.update();
        let seat = Vec3::new(seat_x, 0.1, 0.0);
        let mut p = Player {
            pos: seat,
            ride: Some(PlayerRide {
                entity: deck,
                guid: DECK,
                local_pos: seat,
                boat_yaw: 0.0,
                placed: true,
            }),
            ..Default::default()
        };
        p.collision_body.radius = 0.3;
        app.world_mut()
            .entity_mut(deck)
            .get_mut::<Transform>()
            .unwrap()
            .translation
            .x = deck_to;
        let index = crate::net::GuidIndex([(DECK, deck)].into_iter().collect());
        let mut slot = Some(p);
        app.world_mut()
            .run_system_once(
                move |transports: TransportQuery,
                      world: benilla_world::collision::WorldCollision| {
                    let mut cam = FlyCam {
                        yaw: 0.0,
                        pitch: 0.0,
                        speed: 0.0,
                    };
                    let mut p = slot.take().expect("one run");
                    carry(&mut p, &mut cam, &transports, &index, Some(&world));
                    p
                },
            )
            .expect("runs")
    }

    /// The carrier push (`0x6343b0`): a lift that carries its rider into a wall stops the rider
    /// at the wall, which starts its fall and takes it off the transport; a clear carry leaves the
    /// ride alone. A rider against the wall when the carry starts is stopped where it stands: the
    /// push tests only whether the sweep met a facet (`0x6345cb`).
    #[test]
    fn a_lift_that_carries_its_rider_into_a_wall_pushes_it_off() {
        let lift = crate::transport::Transport::parked_for_test;
        let clear = carried_toward_a_wall(lift(), false, 1.0, 0.5);
        assert!(
            clear.ride.is_some() && (clear.pos.x - 1.5).abs() < 1.0e-4,
            "a carry in the clear moves the rider with the deck: x {}",
            clear.pos.x
        );
        let blocked = carried_toward_a_wall(lift(), false, 1.0, 2.0);
        assert!(
            blocked.ride.is_none(),
            "carried into the wall, the rider leaves the transport"
        );
        assert!(
            blocked.pos.x <= 2.0 - 0.3 + 1.0e-3 && blocked.pos.x > 1.0,
            "and stops at the wall, its box against it: x {}",
            blocked.pos.x
        );
        assert!(
            blocked.ref_body.st.flags & 0x2000 != 0,
            "and starts a fall from there (`0x7c61c0`)"
        );
        // Half a thousandth of a yard short of the wall, under the sweep's own skin.
        let touching = carried_toward_a_wall(lift(), false, 1.6995, 0.5);
        assert!(
            touching.ride.is_none() && touching.pos.x < 1.7 + 1.0e-3,
            "a rider against the wall at the start is stopped there: x {}",
            touching.pos.x
        );
    }

    /// The push's class word (0x111 or 0x2111, `0x6344d5`) has no bit of 0xf00000, so its list
    /// holds no game object: a lift carries its rider through a door's mesh.
    #[test]
    fn a_lift_carries_its_rider_through_a_game_object() {
        let p = carried_toward_a_wall(
            crate::transport::Transport::parked_for_test(),
            true,
            1.0,
            2.0,
        );
        assert!(
            p.ride.is_some() && (p.pos.x - 3.0).abs() < 1.0e-4,
            "the push lists no game object: x {}",
            p.pos.x
        );
    }

    /// A ship's tick (`0x5f50a0`) sweeps nothing: only a lift's (`0x5f5f10`) calls the push, so a
    /// ship carries its rider through whatever its berth overlaps.
    #[test]
    fn a_ship_carries_its_rider_through_a_wall() {
        let p = carried_toward_a_wall(
            crate::transport::Transport::sailing_for_test((0, 0)),
            false,
            1.0,
            2.0,
        );
        assert!(
            p.ride.is_some() && (p.pos.x - 3.0).abs() < 1.0e-4,
            "a ship does not sweep its riders: x {}",
            p.pos.x
        );
    }

    /// Undercity's lift car 20652 descends 96.5 yd in 3.33 s (`TransportAnimation.dbc`).
    const LIFT_DROP_SPEED: f32 = 28.95;

    /// A 60 fps jump on a descending deck, carried every frame as `carry` does: the launch height
    /// rides the deck, so the landing reads the deck-frame drop of a flat jump.
    #[test]
    fn a_jump_on_a_descending_lift_lands_with_no_fall_height() {
        let dt = 1.0 / 60.0;
        let mut deck_y = 100.0;
        let mut p = Player {
            pos: Vec3::new(0.0, deck_y, 0.0),
            launch_vz: JUMP_SPEED,
            ..Default::default()
        };
        let (mut height, mut vz) = (0.0_f32, JUMP_SPEED);
        let (mut latched, mut frames) = (false, 0);
        let descent = loop {
            if frames > 0 {
                deck_y -= LIFT_DROP_SPEED * dt;
                p.carry_to(Vec3::new(0.0, deck_y + height, 0.0));
            }
            let launch_y = p.pos.y;
            let (v1, mean) = fall_step(vz, dt, TERMINAL_VELOCITY);
            vz = v1;
            height += mean * dt;
            let airborne = height > 0.0;
            if !airborne {
                height = 0.0;
            }
            p.pos.y = deck_y + height;
            let edges = p.advance_airborne_arc(airborne, frames == 0, frames as f32 * dt, launch_y);
            latched |= p.fall_far;
            frames += 1;
            if edges.landed {
                break p.fall_start_y - p.pos.y;
            }
            assert!(frames < 120, "the arc lands");
        };
        let air_time = frames as f32 * dt;
        assert!(
            (air_time - 2.0 * JUMP_SPEED / GRAVITY).abs() < 2.0 * dt,
            "a full flat arc, {air_time} s"
        );
        assert!(
            descent.abs() < 0.01,
            "a flat jump drops nothing in the deck's frame, not the deck's {descent} yd"
        );
        assert!(descent < crate::creature_anim::HARD_LANDING_DESCENT);
        assert!(!latched, "nor does it latch FALLINGFAR");
    }
}
