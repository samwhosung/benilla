//! While the loading screen covers the frame, no mouse or keyboard input reaches anything: one
//! cut at the source, in `PreUpdate` after `InputSystems`, so no consumer needs to know the cover.
//! The reference does the same: the raise (`0x406800`, `0x4068e0 call 0x4069e0`) registers the
//! stub `0x406a50` (`xor eax,eax; ret`) at priority 8.0 on event categories 1, 8 (key down), 0xa
//! (repeat), 0xb (button down) and 0xc (mouse move), above every `CSimpleTop` handler at 1.0; the
//! dispatcher `0x4245b0` stops on a zero return (`0x4246ad`), and the dismiss `0x407e80`
//! unregisters them.
//! Category 0xc feeds `UpdateMouseFocus` (`0x7660d0`), so the cursor freezes.
//!
//! - Up edges are swallowed too, which matches by outcome: the reference's held key comes back
//!   released on world enter (`0x4908c0 → 0x49093c → 0x5144c0`).
//! - Deviation: the wheel is swallowed, where the reference still zooms the hidden camera, because
//!   nothing should act through the screen.
//! - Deviation: the world pick is cleared, where the reference's freezes: the screen's layer
//!   blocks the frame pass (bit 0 clear, `0x406808` → `0x4083c0`), so `0x481790` does not run,
//!   except after a transport arrival (`0x5debb6`), when it picks at the frozen point.
//!
//! Taken: the button planes ([`swallow`]), the raw message queues and the window's event stream
//! (no reader but the input records'), the mouse accumulators, and the window's cursor position,
//! blanked within each covered frame so every hit-test takes its pointer-outside-the-window path
//! ([`CoveredPointer`]). Not taken: synthetic probe input, written in `Update` or ordered after
//! [`CoverInput`]. The cursor art (`0x6e4940`, the plain arrow) lives in [`crate::cursor`]. There
//! is no dev exemption; a stuck load is diagnosed by [`super::WAIT_LOG_AFTER`].

use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::{
    AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButtonInput, MouseMotion, MouseWheel,
};
use bevy::math::DVec2;
use bevy::prelude::*;
use bevy::window::{CursorMoved, PrimaryWindow, WindowEvent};

use super::LoadingScreen;

/// The set [`swallow_input_under_the_cover`] runs in, between `InputSystems` and
/// `UiSystems::Focus`; the capture probes that write input in `PreUpdate` order after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CoverInput;

/// winit's cursor position, kept while the cover has the window's blanked for one frame: blanked
/// in [`CoverInput`], handed back in `PostUpdate` ([`hand_back_the_covered_pointer`]), so the window
/// leaves every frame as winit left it and the pointer is live again the frame the cover drops.
///
/// Both writes bypass change detection. `changed_windows` warps the OS pointer whenever a changed
/// `Window` holds a position its cache does not, and something marks the window changed every frame
/// in play, so a blank it saw would make winit's next position a warp; Wayland refuses one on an
/// unlocked pointer ("cursor position can be set only for locked cursor").
#[derive(Resource, Default)]
pub(crate) struct CoveredPointer {
    /// winit's position under this frame's blank, in physical pixels; `None` with no blank.
    blanked: Option<DVec2>,
}

/// One frame's swallow of one button plane: a press arriving under the cover is erased, and a
/// button held from before it is released once with a real edge, so a gesture in flight unwinds.
/// Later covered frames find nothing pressed, so the edge comes once per cover.
fn swallow<T>(input: &mut ButtonInput<T>)
where
    T: Copy + Eq + std::hash::Hash + Send + Sync + 'static,
{
    let arrived: Vec<T> = input.get_just_pressed().copied().collect();
    for button in arrived {
        input.reset(button);
    }
    input.release_all();
}

/// `swallow` for a non-`Copy` button type (`ButtonInput<Key>`).
fn swallow_cloned<T>(input: &mut ButtonInput<T>)
where
    T: Clone + Eq + std::hash::Hash + Send + Sync + 'static,
{
    let arrived: Vec<T> = input.get_just_pressed().cloned().collect();
    for button in arrived {
        input.reset(button);
    }
    input.release_all();
}

/// The raw input-message queues, as one [`bevy::ecs::system::SystemParam`] to stay under Bevy's
/// 16-parameter ceiling.
#[derive(bevy::ecs::system::SystemParam)]
struct RawInput<'w> {
    keyboard: ResMut<'w, Messages<KeyboardInput>>,
    buttons: ResMut<'w, Messages<MouseButtonInput>>,
    motion: ResMut<'w, Messages<MouseMotion>>,
    wheel: ResMut<'w, Messages<MouseWheel>>,
    moved: ResMut<'w, Messages<CursorMoved>>,
    /// The window's stream, the input records' source (`crate::ui_script::InputRecords`).
    window: Option<ResMut<'w, Messages<WindowEvent>>>,
}

impl RawInput<'_> {
    fn drain(&mut self) {
        self.keyboard.clear();
        self.buttons.clear();
        self.motion.clear();
        self.wheel.clear();
        self.moved.clear();
        if let Some(window) = self.window.as_mut() {
            window.clear();
        }
    }
}

/// The button planes and the accumulators, as one param.
#[derive(bevy::ecs::system::SystemParam)]
struct Buttons<'w> {
    keys: ResMut<'w, ButtonInput<KeyCode>>,
    logical: ResMut<'w, ButtonInput<Key>>,
    mouse: ResMut<'w, ButtonInput<MouseButton>>,
    motion: ResMut<'w, AccumulatedMouseMotion>,
    scroll: ResMut<'w, AccumulatedMouseScroll>,
}

impl Buttons<'_> {
    fn swallow_all(&mut self) {
        swallow(&mut *self.keys);
        swallow_cloned(&mut *self.logical);
        swallow(&mut *self.mouse);
        *self.motion = AccumulatedMouseMotion::default();
        *self.scroll = AccumulatedMouseScroll::default();
    }
}

/// `PreUpdate`, in [`CoverInput`]: take the whole input plane while the cover is up. The cover
/// rises in `Update`, so its raise frame still takes input; that frame is also the first to draw
/// it, so input stops exactly on the frames after the cover was shown.
fn swallow_input_under_the_cover(
    screen: Res<LoadingScreen>,
    mut pointer: ResMut<CoveredPointer>,
    mut window: Query<&mut Window, With<PrimaryWindow>>,
    mut buttons: Buttons,
    mut raw: RawInput,
) {
    if !screen.covering() {
        return;
    }

    buttons.swallow_all();
    raw.drain();

    // bevy_winit has already applied this frame's cursor events, so `Some` is the live pointer;
    // a pointer outside the window has nothing to blank.
    if let Ok(mut window) = window.single_mut() {
        if let Some(here) = window.physical_cursor_position() {
            pointer.blanked = Some(here.as_dvec2());
            window
                .bypass_change_detection()
                .set_physical_cursor_position(None);
        }
    }
}

/// `PostUpdate`, after every reader: hand winit's position back under this frame's blank, unless
/// something wrote the window's position since. Ahead of the present hold's own hand-back
/// ([`super::hold`]), which restores what was there before both.
fn hand_back_the_covered_pointer(
    mut pointer: ResMut<CoveredPointer>,
    mut window: Query<&mut Window, With<PrimaryWindow>>,
) {
    let Some(live) = pointer.blanked.take() else {
        return;
    };
    if let Ok(mut window) = window.single_mut() {
        if window.physical_cursor_position().is_none() {
            window
                .bypass_change_detection()
                .set_physical_cursor_position(Some(live));
        }
    }
}

/// Wire the gate; called by [`super::LoadingScreenPlugin`] so the cover and its input rule are
/// never registered apart.
pub(super) fn build(app: &mut App) {
    app.init_resource::<CoveredPointer>()
        .add_systems(
            PreUpdate,
            swallow_input_under_the_cover
                .in_set(CoverInput)
                // Before `UiSystems::Focus`, Bevy's own `PreUpdate` reader, which hit-tests the
                // cursor into `Interaction`.
                .after(bevy::input::InputSystems)
                .before(bevy::ui::UiSystems::Focus),
        )
        .add_systems(
            PostUpdate,
            // After the camera update, the other reader of the window in this schedule.
            hand_back_the_covered_pointer
                .after(bevy::camera::CameraUpdateSystems)
                .before(super::hold::PointerHandBack),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::ButtonState;

    #[test]
    fn a_press_under_the_cover_never_happened_and_a_held_one_is_released_once() {
        let mut keys = ButtonInput::<KeyCode>::default();

        // Held from before the cover: `clear` drops its `just_pressed` edge, as a new frame does.
        keys.press(KeyCode::KeyW);
        keys.clear();
        keys.press(KeyCode::Space);

        swallow(&mut keys);

        assert!(!keys.pressed(KeyCode::Space), "the arrival is erased");
        assert!(!keys.just_pressed(KeyCode::Space), "…edge and all");
        assert!(
            !keys.just_released(KeyCode::Space),
            "a press that never happened cannot release either"
        );
        assert!(!keys.pressed(KeyCode::KeyW), "the held key is let go");
        assert!(
            keys.just_released(KeyCode::KeyW),
            "…with a real release edge, so a held MOVEFORWARD binding unwinds"
        );

        keys.clear();
        swallow(&mut keys);
        assert_eq!(
            keys.get_just_released().count(),
            0,
            "the release is delivered exactly once per cover, not every frame"
        );
        assert_eq!(keys.get_pressed().count(), 0);
    }

    #[test]
    fn an_os_release_under_the_cover_is_silent() {
        let mut keys = ButtonInput::<KeyCode>::default();
        keys.press(KeyCode::KeyW);
        keys.clear();
        swallow(&mut keys); // frame 1: W released, with its edge

        keys.clear(); // frame 2's head, as bevy's own input systems do it
        keys.release(KeyCode::KeyW); // the player physically lets go
        swallow(&mut keys);
        assert!(
            !keys.just_released(KeyCode::KeyW),
            "no second release edge for the same key"
        );
    }

    /// Against a real `App` and Bevy's `InputSystems`.
    /// What the frame's readers saw of the pointer, written in `Update`.
    #[derive(Resource, Default)]
    struct Seen(Vec<Option<Vec2>>);

    fn see(window: Query<&Window, With<PrimaryWindow>>, mut seen: ResMut<Seen>) {
        seen.0.push(
            window
                .single()
                .ok()
                .and_then(|w| w.physical_cursor_position()),
        );
    }

    /// The cover's systems as the plugin wires them, an `Update` reader between, and a window.
    fn cover_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((
            bevy::input::InputPlugin,
            // For `Messages<CursorMoved>` and the window types; the test spawns its own window.
            bevy::window::WindowPlugin {
                primary_window: None,
                exit_condition: bevy::window::ExitCondition::DontExit,
                ..default()
            },
        ))
        .init_resource::<LoadingScreen>()
        .init_resource::<CoveredPointer>()
        .init_resource::<Seen>()
        .add_systems(
            PreUpdate,
            swallow_input_under_the_cover
                .in_set(CoverInput)
                .after(bevy::input::InputSystems),
        )
        .add_systems(Update, see)
        .add_systems(PostUpdate, hand_back_the_covered_pointer);
        let window = app
            .world_mut()
            .spawn((
                Window {
                    resolution: bevy::window::WindowResolution::new(800, 600),
                    ..default()
                },
                PrimaryWindow,
            ))
            .id();
        (app, window)
    }

    /// winit writing the pointer, as its `CursorMoved` and `CursorLeft` handlers do.
    fn put(app: &mut App, window: Entity, at: Option<DVec2>) {
        app.world_mut()
            .entity_mut(window)
            .get_mut::<Window>()
            .unwrap()
            .set_physical_cursor_position(at);
    }

    fn position(app: &App, window: Entity) -> Option<Vec2> {
        app.world()
            .entity(window)
            .get::<Window>()
            .unwrap()
            .physical_cursor_position()
    }

    fn last_changed(app: &App, window: Entity) -> impl PartialEq + std::fmt::Debug {
        app.world()
            .entity(window)
            .get_ref::<Window>()
            .unwrap()
            .last_changed()
    }

    #[test]
    fn a_covered_frame_hands_no_input_to_anyone_and_no_pointer_to_its_readers() {
        let (mut app, window) = cover_app();
        put(&mut app, window, Some(DVec2::new(400.0, 300.0)));
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);

        app.update();
        assert_eq!(
            app.world().resource::<Seen>().0,
            [Some(Vec2::new(400.0, 300.0))],
            "no cover, no blanking"
        );
        assert!(
            app.world()
                .resource::<ButtonInput<KeyCode>>()
                .pressed(KeyCode::KeyW),
            "no cover, no swallow"
        );

        app.world_mut().resource_mut::<LoadingScreen>().active = true;
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::Space,
            logical_key: Key::Space,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window,
        });
        app.update();

        assert_eq!(
            app.world().resource::<Seen>().0[1],
            None,
            "the pointer is not in the window while the cover is up — the one fact every \
             hit-test in the client already handles"
        );
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        assert_eq!(keys.get_pressed().count(), 0, "no key survives the cover");
        assert!(
            keys.just_released(KeyCode::KeyW),
            "…and the one held across the raise is released with an edge"
        );
        assert!(
            !keys.pressed(KeyCode::Space) && !keys.just_pressed(KeyCode::Space),
            "the press that arrived under the cover never happened"
        );
        assert!(
            app.world().resource::<Messages<KeyboardInput>>().is_empty(),
            "the raw queue is drained too, so a MessageReader sees nothing either"
        );
        assert_eq!(
            position(&app, window),
            Some(Vec2::new(400.0, 300.0)),
            "the frame ends with winit's position, as winit left it"
        );

        app.world_mut().resource_mut::<LoadingScreen>().active = false;
        app.update();
        assert_eq!(
            app.world().resource::<Seen>().0[2],
            Some(Vec2::new(400.0, 300.0)),
            "the pointer is live on the frame the cover drops, without a mouse move"
        );
    }

    /// bevy_winit warps the OS pointer for a changed window whose position its cache lacks, and
    /// Wayland refuses a warp of an unlocked pointer, so the cover never marks the window changed.
    #[test]
    fn the_cover_never_moves_the_os_pointer() {
        let (mut app, window) = cover_app();
        put(&mut app, window, Some(DVec2::new(400.0, 300.0)));
        app.update();
        app.world_mut().resource_mut::<LoadingScreen>().active = true;

        let before = last_changed(&app, window);
        app.update();
        app.update();
        assert_eq!(
            last_changed(&app, window),
            before,
            "blank and hand-back both bypass change detection"
        );
        assert_eq!(position(&app, window), Some(Vec2::new(400.0, 300.0)));

        // A moving mouse: winit's fresher position is the one handed back.
        put(&mut app, window, Some(DVec2::new(120.0, 90.0)));
        app.update();
        assert_eq!(app.world().resource::<Seen>().0.last(), Some(&None));
        assert_eq!(position(&app, window), Some(Vec2::new(120.0, 90.0)));

        // A pointer the player took out of the window: nothing to blank, nothing written back.
        put(&mut app, window, None);
        let before = last_changed(&app, window);
        app.update();
        assert_eq!(position(&app, window), None);
        assert_eq!(last_changed(&app, window), before);

        // A position written under the blank (a probe's aim) is left standing.
        put(&mut app, window, Some(DVec2::new(10.0, 10.0)));
        app.add_systems(
            Update,
            move |mut w: Query<&mut Window, With<PrimaryWindow>>| {
                w.single_mut()
                    .unwrap()
                    .set_physical_cursor_position(Some(DVec2::new(50.0, 60.0)));
            },
        );
        app.update();
        assert_eq!(position(&app, window), Some(Vec2::new(50.0, 60.0)));
    }
}
