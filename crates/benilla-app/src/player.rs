//! The avatar, the camera and their input: free-fly until the server places us, then third-person
//! control of our body, a kinematic capsule over avian's `MoveAndSlide`, streamed to the server as
//! the active mover. The cursor is [`crate::cursor`]'s; this module only hides it for mouselook.
//!
//! As in 1.12, right-drag turns the character, left-drag orbits the camera, both buttons run
//! forward steering like a right-drag, and the wheel zooms within `cameraDistanceMax`; the
//! auto-follow (`cameraSmoothStyle`, [`camera::FollowStyle`]) reels a left-drag orbit back in. The
//! dev chord with `F` toggles free-fly, and with `G` lands the avatar at the camera ([`land`]).
//!
//! This file holds the plugin and its ordering edges, the types the modules beside it share
//! ([`Player`], [`BodyQuery`], [`TransportQuery`], [`StandStateRequest`]) and the
//! `UNIT_FIELD_FLAGS` bits with several readers; the per-frame system is [`controller::control`].

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::window::{CursorOptions, PrimaryWindow};

use crate::creature_anim::{move_flags, wrap_pi, BodyTwist, MovementState};
use crate::net::{ClientCommand, Embodied, NetCommands, TeleportMessage, WorldportMessage};
use crate::ui_script::InspectMode;
use benilla_assets::coords::wow_to_bevy;
use benilla_assets::AssetSet;
use benilla_world::schedule::WorldStage;

mod approach;
mod arc;
mod net;
// Writes the frame onto the body we drive: pose, `MovementState`, the counter-twist gap.
mod body_pose;
pub(crate) mod camera;
mod camera_axes;
mod camera_channel;
mod camera_clip;
pub(crate) mod camera_dynamics;
pub(crate) mod camera_zoom;
mod controller;
mod world_focus;
#[cfg(test)]
pub(crate) use world_focus::insert_test_room;
/// The reload gate and the destination's residency, which a cinematic's far shot waits on as a
/// teleport does.
pub(crate) use world_focus::{is_far_reload, residency_reached};
pub(crate) use world_focus::{publish_caster_outdoors, BarUnitOutdoors, PlayerOutdoors};
// The remembered camera pose, inside `player/` to read the rig's `pub(super)` fields.
mod camera_saved;
mod camera_water;
// The five named camera views, inside `player/` to write the rig's `pub(super)` fields.
pub(crate) mod camera_view;
pub(crate) mod drunk;
pub(crate) mod edge;
mod embody;
mod flags;
mod follow;

mod gait;
mod input;
// `pub(crate)` for its `LandHere` message, which the debug panel writes.
pub(crate) mod land;
mod move_trace;
mod movement_net;
pub(crate) use movement_net::send_heartbeat;
mod posture;
// A movement command's press or release, run inside the frame's input records.
mod press;
// `pub(crate)`: a remote mover's dead-reckon (`crate::net::motion::remote`) steps through the same
// walk resolve, as the reference runs every mover through one controller.
pub(crate) mod mover;
mod scoped_view;
// Riding a transport: the deck carry and attach.
mod ride;
mod server_ride;
mod setup;
mod state;
mod swim;
mod view_subject;
/// A far-sight pose, for a test that seats the camera on another object.
#[cfg(test)]
pub(crate) use view_subject::RemoteView;
#[cfg(test)]
mod teleport_hold_tests;
mod walk;
mod wire_in;
pub(crate) use wire_in::regain_control_on_arrival;

/// The net drain, whose self create gives control back ([`regain_control_on_arrival`]): every
/// system that reads the mover's lock runs after it in the frame, so it sees the restored lock,
/// not the lost one.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ControlRestore;

// The last writer of a self body part's render alpha: `entities::apply_unit_mat_alpha` orders
// itself before it.
pub(crate) use camera::apply_self_model_fade;
pub(crate) use camera_saved::{camera_at_interface_load, rebuild_camera};
use controller::control;
pub(crate) use controller::LookSample;
// The private camera and `state` items are re-imported for the modules beside this one, which
// name them `super::X`.
pub(crate) use camera::{
    head_height, CameraControl, CameraPivot, LookConfig, LookLive, LookSteps, Looked, PressGesture,
};
use camera::{model_pivot_height, run_look_session, FlyCam, LookButton};
use camera_zoom::{glide_zoom, CAM_DIST_DEFAULT};
// `/follow`: chat sends the request, `crate::target` resolves the subject into the state, and
// `follow` owns the motion.
#[cfg(test)]
pub(crate) use follow::release_owed_for_test;
pub(crate) use follow::{FollowRequest, FollowState};
// Click to Move: `crate::target`'s dispatchers start it and run the verb it owes on arrival.
pub(crate) use approach::on_cvar as approach_on_cvar;
pub(crate) use approach::{
    can_auto_interact, cancel_move_action_on_ui_shutdown, end_auto_move, stop_auto_move, Approach,
    ApproachVerb, AutoMove, AutoMoveStop, Refused, Subject, RANGE_STOP_FRACTION, TALK_STOP,
};
/// `SetStandState` run inside a script call.
pub(crate) use posture::{stand_up_for_attack, stand_up_refused, SheathToggle, StandSetter};
pub(crate) use press::{CallAutorun, Called, CommandSteps, TickLegs};
pub(crate) use state::{
    view_is_out, MoverInput, MoverLock, OwnControlLost, Player, PlayerCapsule, StandPending,
    CAPSULE_HEIGHT, CAPSULE_RADIUS, CREATURE_STEP_UP_HEIGHT, DEFAULT_COLLISION_HEIGHT,
    FEATHER_TERMINAL_VELOCITY, GRAVITY, HOVER_CLIMB_RATE, HOVER_HEIGHT, SETTLE_TIMEOUT,
    STEP_UP_HEIGHT, TERMINAL_VELOCITY,
};
use state::{
    MoveSpeed, PlayerRide, AIR_NUDGE_SPEED, FALL_FAR_DROP, FALL_FAR_TIME, GROUND_COS, GROUND_PROBE,
    JUMP_SPEED, LAND_PROBE, RUN_BACK_RATIO, STATIONARY_CHASE_RATE, STEP_SLOPE_RATIO, TURN_RATE,
    TURN_RATE_MOVING, WALK_RATIO, WATER_WALK_PITCH_FLOOR,
};
/// The swim boundary `0.75·h`, also the wade ceiling, for the creature swim marker and the
/// footstep splash, which have no `Player`.
pub(crate) use swim::{may_swim, swim_enter_depth};
/// The camera on a followed object, for the tests of the arrows' feeds.
#[cfg(test)]
pub(crate) use view_subject::followed_tests::camera_on_an_eye;
/// The camera's followed unit when not our body; [`crate::camera_shake`] takes its body frame and
/// two suspend gates from it, as the reference does from `[cam+0x88]`.
pub(crate) use view_subject::{FarSight, FollowedObject, ViewSubject};

/// `UNIT_FLAG_STUNNED`, the `UNIT_FIELD_FLAGS` bit that stops turning. The reference reads it off
/// the descriptor (`[[unit+0x110]+0xa0]`, predicate `0x5145b0`, an inverted `not/shr/and` test) at
/// `0x514755`, which skips the turn and pitch emitters and stops either in flight. StartTurn
/// (`0x602b20`) and StartPitch (`0x602b80`), the only two of the twelve relayed `MSG_MOVE_*`
/// wrappers with a stun test, refuse on it, and it suppresses the auto-face smoothing
/// (`0x600dd7`). No reader touches animation: its sites at `0x5eb4f2` and `0x5ec219` are in
/// `ToggleSheath` (`0x5eb480`) and `CanLootNow` (`0x5ec110`).
///
/// vmangos's stun aura sets it (`SpellAuras.cpp:3523`) and roots (`SpellAuras.cpp:3542`), where a
/// root aura only roots (`SpellAuras.cpp:3772`): a rooted player can still turn, a stunned one
/// cannot.
pub(crate) const UNIT_FLAG_STUNNED: u32 = 0x0004_0000;

/// `UNIT_FIELD_FLAGS` bit 0x1, `0x5fa5dd`: the server controls the unit.
const UNIT_FLAG_SERVER_CONTROLLED: u32 = 0x0000_0001;
/// `UNIT_FIELD_FLAGS` bit 0x2, `0x5fa55e`: with it set the `0xc00004` test is skipped.
const UNIT_FLAG_SKIP_CONTROL_TEST: u32 = 0x0000_0002;
/// `UNIT_FLAG_POSSESSED`, `0x5fa582`.
const UNIT_FLAG_POSSESSED: u32 = 0x0100_0000;

/// A unit as `IsSelfControlled` reads it: its descriptor and whether it is player-type
/// (`[[obj+8]+8] & 0x10`, `0x5fa5cd`).
pub(crate) type ControlSubject<'a> = (&'a benilla_protocol::ObjectFields, bool);

/// `IsSelfControlled` (`0x5fa550`), on the unit's `UNIT_FIELD_FLAGS` at `+0xa0`:
/// - unless bit 0x2 is set, any of `DISABLE_MOVE` (`0x4`), `CONFUSED` (`0x400000`) or `FLEEING`
///   (`0x800000`), the literal `0xc00004`, answers false (`0x5fa566`);
/// - `POSSESSED` (`0x1000000`) answers with the same question of the charmer, else the creator
///   (`UNIT_FIELD_CHARMEDBY` at `+0x10`, else `UNIT_FIELD_CREATEDBY` at `+0x20`), found among the
///   units in view (`0x468460`, mask `0x8`); one not in view answers false (`0x5fa5c3`);
/// - otherwise true only for a player-type object with no charmer and bit 0x1 clear.
///
/// `find` is the object manager's unit lookup by guid. The reference recurses without a bound; a
/// charm cycle, which a server never sends, ends false here at [`MAX_CONTROL_HOPS`].
pub(crate) fn self_controlled<'a>(
    subject: ControlSubject<'a>,
    find: impl Fn(u64) -> Option<ControlSubject<'a>>,
) -> bool {
    /// More hops than any real charm chain.
    const MAX_CONTROL_HOPS: u32 = 16;
    /// `DISABLE_MOVE | CONFUSED | FLEEING`, the reference's literal `0xc00004`.
    const NOT_SELF_CONTROLLED: u32 = 0x0000_0004 | 0x0040_0000 | 0x0080_0000;
    let mut current = subject;
    for _ in 0..MAX_CONTROL_HOPS {
        let (fields, is_player) = current;
        let flags = fields.unit_flags();
        if flags & UNIT_FLAG_SKIP_CONTROL_TEST == 0 && flags & NOT_SELF_CONTROLLED != 0 {
            return false;
        }
        if flags & UNIT_FLAG_POSSESSED != 0 {
            let controller = fields
                .unit_charmed_by()
                .or_else(|| fields.unit_created_by());
            match controller.and_then(&find) {
                Some(next) => current = next,
                None => return false,
            }
            continue;
        }
        return is_player
            && fields.unit_charmed_by().is_none()
            && flags & UNIT_FLAG_SERVER_CONTROLLED == 0;
    }
    false
}

/// `UNIT_FLAG_IN_COMBAT`, bit 19 of `UNIT_FIELD_FLAGS` (vmangos `UnitDefines.h:564`), read by the
/// client as `shr reg,0x13; test rl,1`. The local player has no separate combat latch: its two
/// hardcoded readers (`0x482f70`, `0x4d6038`) and `UnitAffectingCombat("player")` read this bit.
pub(crate) const UNIT_FLAG_IN_COMBAT: u32 = 0x0008_0000;

/// `UNIT_FLAG_TAXI_FLIGHT`, bit 20 of `UNIT_FIELD_FLAGS` (vmangos `UnitDefines.h:565`), read by the
/// client as `shr reg,0x14; test rl,1` at 20 sites with no shared gate, among them
/// `SetStandState`'s third guard, the idle auto-AFK gate and `UnitOnTaxi`.
pub(crate) const UNIT_FLAG_TAXI_FLIGHT: u32 = 0x0010_0000;

/// A stand-state request for [`posture`]'s one setter, the client's `SetStandState` (`0x5ed430`:
/// send `CMSG_STANDSTATECHANGE` and apply locally through `0x6127b0`), made where no call runs it
/// at once: the idle sit, the approach's stand, and the attack's stand, whose packet goes out in
/// place ([`stand_up_for_attack`]). A script call runs the setter inside the call
/// ([`StandSetter`]). States are `UnitStandStateType`: 0 stand, 1 sit, 3 sleep, 8 kneel.
#[derive(bevy::ecs::message::Message, Clone, Copy, Debug)]
pub(crate) struct StandStateRequest {
    pub(crate) state: u8,
    /// The packet went out where the request was made, past the gate: the setter owes the local
    /// apply alone.
    pub(crate) sent: bool,
}

/// The active player, whichever body is driven: what the posture verbs read and act on, as the
/// stand-state setter `0x5ed430` and the sheathe toggle `0x5eb480` each refuse any unit but the
/// active player (`0x5ed46c`, `0x5eb4ba`). Its entity, its driver and committed sheath state, its
/// descriptor, its hands and whether it is the driven body; its attack target (`[+0xc48]`) and
/// precast as the queued unit edits leave them, since the controller runs ahead of the VM pass's
/// end, which applies them.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct SelfPosture<'w, 's> {
    me: Query<'w, 's, SelfPostureRow, (With<crate::net::SelfPlayer>, Without<FlyCam>)>,
    edits: Option<Res<'w, crate::creature_anim::UnitEdits>>,
}

/// What [`SelfPosture`] reads off the active player's own components.
type SelfPostureRow = (
    Entity,
    Option<(
        &'static crate::creature_anim::AnimDriver,
        &'static crate::creature_anim::CommittedSheath,
    )>,
    Option<&'static crate::net::ObjectStore>,
    Option<&'static crate::creature_anim::Wielded>,
    Has<Embodied>,
);

impl SelfPosture<'_, '_> {
    /// The active player's row: entity, driver and committed sheath, descriptor, attacking, hands,
    /// precast and driven.
    pub(super) fn single(&self) -> Option<posture::SelfPostureItem<'_>> {
        let (e, anim, store, wielded, embodied) = self.me.single().ok()?;
        let edits = self.edits.as_deref();
        let engaged = edits.is_some_and(|edits| edits.attacking(e));
        let precast = edits.is_some_and(|edits| edits.precast(e).is_some());
        Some((e, anim, store, engaged, wielded, precast, embodied))
    }
}

/// The body we drive: our own avatar, or a possessed creature. Everything reads its pivot, speeds,
/// scale and descriptor off the entity, so a creature needs nothing special.
pub(super) type BodyQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Transform,
        Option<&'static mut MovementState>,
        Option<&'static CameraPivot>,
        // The driver and the unit's committed sheath state, which it requires.
        Option<(
            &'static crate::creature_anim::AnimDriver,
            &'static crate::creature_anim::CommittedSheath,
        )>,
        Option<&'static crate::net::ObjectStore>,
        Option<&'static crate::net::UnitSpeeds>,
        Option<&'static mut BodyTwist>,
        // Both hands and the ranged slot, for the `Z` toggle's cycle (the reference's
        // `GetWeapon(0/1/2)`).
        Option<&'static crate::creature_anim::Wielded>,
        // The raw `OBJECT_FIELD_SCALE_X` for the pivot height, not the transform's 2 s-eased scale.
        Option<&'static crate::net::NetEntity>,
    ),
    (With<Embodied>, Without<FlyCam>),
>;

/// The armed transports, for the deck carry ([`ride`]) and its hold aboard (`TransportVolume`,
/// `0x6173b0`). `ColliderAabb` is for the ride trace:
/// avian refreshes it in `FixedPostUpdate`, before `tick_transports` moves the deck in `Update`, so
/// the broad-phase box lags its deck by a frame.
pub(super) type TransportQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static crate::net::Guid,
        Option<&'static avian3d::prelude::ColliderAabb>,
        Option<&'static crate::transport::TransportVolume>,
        // The deck's colliders, which the carrier push leaves out of its query (`0x6343b0`).
        Option<&'static avian3d::prelude::RigidBodyColliders>,
    ),
    (
        With<crate::transport::Transport>,
        Without<Embodied>,
        Without<FlyCam>,
    ),
>;

/// The stream focus's publish and the post-snap hold's release, which write the player's settle
/// state: a reader of it this frame runs after the set.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WorldFocusSet;

/// The controller's ordering handle, for anything that writes the aim or the camera rig before
/// `control` reads them (`capture::probe_look`, `capture::probe_cam`).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PlayerControlSet;

/// The world's mouse among the frame's input records, after the UI's ([`crate::ui_script::UiInput`],
/// whose hover and press consumption it reads) and ahead of the net drain: which buttons the world
/// owns and the look session ([`controller::sample_look`]), as the reference's world-frame mouse
/// handlers run in the window input (`0x423920` at `0x420d23`). The world click is the input
/// records' own ([`crate::target::world_steps`]).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WorldMouse;

/// The player and camera: spawns the camera and avatar resources, and runs the controller.
pub(crate) struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        follow::plugin(app);
        approach::plugin(app);
        camera_clip::plugin(app);
        camera_saved::plugin(app);
        camera_view::plugin(app);
        // The stream focus is published after `control`'s teleport snap and before the stream
        // stage, and the post-snap hold released after it. Both edges are needed: without
        // `.after(Input)` the focus can precede the snap, the world streams around the departure,
        // and the hold releases at once. Both run among the VM pass's hosts, which read the
        // player's settle state, so a host after them reads this frame's.
        app.add_systems(
            Update,
            (
                (world_focus::publish_viewer, world_focus::publish_view_focus)
                    .after(benilla_world::schedule::WorldStage::Input)
                    .before(benilla_world::schedule::WorldStage::Stream),
                world_focus::release_post_snap_hold
                    .after(benilla_world::schedule::WorldStage::Stream),
            )
                .in_set(WorldFocusSet)
                .in_set(crate::vm_pass::VmPass::Member),
        );
        // The casters' outdoors answers, once this frame's re-place has put the body where it
        // stands; the cast validator's place rungs read them, so it runs among the VM pass's hosts.
        app.init_resource::<PlayerOutdoors>()
            .init_resource::<BarUnitOutdoors>()
            .add_systems(
                Update,
                publish_caster_outdoors
                    .after(WorldFocusSet)
                    .in_set(crate::vm_pass::VmPass::Member),
            );
        app.init_resource::<camera::LookConfig>();
        app.init_resource::<camera_zoom::ZoomLimit>();
        app.init_resource::<camera::FollowConfig>();
        app.init_resource::<OwnControlLost>();
        app.init_resource::<MoverLock>();
        app.init_resource::<StandPending>();
        app.init_resource::<press::CallAutorun>();
        app.init_resource::<press::CallPitch>();
        app.init_resource::<camera_dynamics::CameraOptions>();
        // Far sight resolves `PLAYER_FARSIGHT` to a pose before `control` seats the camera: a
        // separate system, as `control` holds our `Transform` mutably and cannot read another's.
        view_subject::register(app);
        app.init_resource::<view_subject::ViewSubject>()
            .init_resource::<view_subject::FarSight>()
            .init_resource::<scoped_view::ScopedView>()
            .add_systems(
                Update,
                (
                    view_subject::publish_view_subject,
                    // The spyglass zoom (aura 76), before `control`, which takes its start and end
                    // onto the camera.
                    scoped_view::apply_scoped_view,
                )
                    .in_set(WorldStage::Input)
                    .before(control)
                    .in_set(crate::client_state::InWorldGated),
            );
        app.add_systems(
            Startup,
            // After the config load: the camera reads `gxMultisample` once, at spawn.
            setup::setup_player
                .after(AssetSet::Open)
                .after(crate::cvars::CvarLoad),
        )
        // The world camera renders only in world or under the loading screen, whose covered
        // render compiles the world's pipelines before the first visible frame.
        // Before the VM pass, whose script calls read the cameras: the gate is settled first.
        .add_systems(
            Update,
            setup::gate_world_camera.before(crate::vm_pass::VmPass::Start),
        )
        // Off in capture mode, where the harness pins the camera, and in world only, so the glue
        // screens keep the cursor and send no movement.
        .add_systems(
            Update,
            control
                .in_set(PlayerControlSet)
                .in_set(WorldStage::Input)
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>))
                .in_set(crate::client_state::InWorldGated),
        )
        // The posture queue (the `/sit` family), which `control` alone executes.
        .add_message::<StandStateRequest>()
        // Land-here, before `control`, so the frame that applies the teleport takes control back.
        .add_message::<land::LandHere>()
        .add_systems(
            Update,
            land::land_here
                .in_set(WorldStage::Input)
                .before(control)
                .in_set(crate::client_state::InWorldGated),
        )
        // A server spline driving us (Charge, knockback, taxi) is mirrored into `Player` before
        // `control` reads `pos`; gated as `control` is.
        .add_systems(
            Update,
            server_ride::drive_self_ride
                .in_set(WorldStage::Input)
                .before(control)
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>))
                .in_set(crate::client_state::InWorldGated),
        )
        // A session end (a `/logout` or a lost session) drops `active`, re-arming the take-control
        // latch for the next login; ungated, as the message lands while the state flips.
        .add_systems(
            Update,
            wire_in::release_on_session_end.in_set(WorldStage::Input),
        )
        // Embodiment, before every reader of the marker.
        .add_systems(
            Update,
            embody::maintain_embodiment
                .in_set(WorldStage::Input)
                .before(control)
                .before(mirror_mover_collision_height),
        )
        // Before `control`, which evaluates the swim depth lines.
        .add_systems(
            Update,
            mirror_mover_collision_height
                .in_set(WorldStage::Input)
                .before(control),
        )
        // The shake adds its offset after `control` seats the camera, so its distance falloff
        // measures the unshaken eye.
        .add_systems(
            Update,
            crate::camera_shake::apply_camera_shake
                .in_set(WorldStage::Input)
                .after(control)
                // Off in capture mode, where the camera is pinned.
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>)),
        )
        // The cast bar's self-cancel inside the press, between its verdict and its tick, so
        // `CMSG_CANCEL_CAST` goes out ahead of the start (`0x51512a` before `0x5151a0`).
        .configure_sets(
            Update,
            crate::spell::LocalCancel
                .after(press::press_commands)
                .before(press::press_tick),
        )
        // The world's mouse input records, after the UI's and ahead of the packets.
        .configure_sets(
            Update,
            WorldMouse
                .after(crate::ui_script::UiInput)
                .before(WorldStage::Net),
        )
        .init_resource::<LookSample>()
        // Which mouse buttons the world owns, decoded ahead of its readers: the look session,
        // `/follow`'s both-button cancel and the camera's command word.
        .add_systems(
            Update,
            camera::latch_world_mouse
                .in_set(WorldMouse)
                .in_set(crate::client_state::InWorldGated),
        )
        // The look calls the packets' handlers made, after their events and ahead of the tick and
        // the controller.
        .add_systems(
            Update,
            camera::apply_late_look_calls
                .in_set(crate::lanes::UiLanes)
                .after(crate::lanes::fire_in_order)
                .in_set(crate::client_state::InWorldGated),
        )
        // The look session, off that latch, and the tick the frame's command presses and releases
        // run (`0x515090` → `0x514640`), after the press's hand-off; off in capture mode, like
        // `control`.
        .add_systems(
            Update,
            (
                controller::sample_look,
                camera::focus_on_look_edges,
                press::press_commands,
                press::press_tick,
            )
                .chain()
                .in_set(WorldMouse)
                .after(camera::latch_world_mouse)
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>))
                .in_set(crate::client_state::InWorldGated),
        )
        // `/follow` and Click to Move steer before `control`, so the player's own turn input
        // lands after them and wins over their steering.
        .add_systems(
            Update,
            (follow::steer_follow, approach::steer_approach)
                .chain()
                .in_set(WorldStage::Input)
                .before(control)
                .in_set(crate::client_state::InWorldGated),
        )
        // The self-avatar fade shares the `MeshTag` and material channel with the interior
        // classifier and the appear and despawn fades, and writes `Visibility` for the
        // first-person hide, so it runs after them and the model-visibility set; off in capture
        // mode, like the `control` whose alpha it reads.
        .add_systems(
            Update,
            apply_self_model_fade
                .after(benilla_world::interior::classify_entity_interior)
                .after(benilla_world::model_fade::apply_render_fade)
                .after(benilla_world::model_render::ModelVisSet)
                .run_if(not(resource_exists::<crate::run_mode::CaptureMode>)),
        );
    }
}

/// Mirror the driven body's [`crate::entities::CollisionHeight`] onto [`Player`], whose swim depth
/// lines are fractions of it; continuous, since a worldport re-streams the body and a possession
/// swaps it.
fn mirror_mover_collision_height(
    mut player: ResMut<Player>,
    mover: Query<
        (
            &crate::entities::CollisionHeight,
            Option<&crate::entities::CollisionBody>,
        ),
        With<Embodied>,
    >,
) {
    if let Ok((&h, body)) = mover.single() {
        if player.collision_height != h {
            player.collision_height = h;
        }
        let body = body.copied().unwrap_or_default();
        if player.collision_body != body {
            player.collision_body = body;
        }
    }
}
