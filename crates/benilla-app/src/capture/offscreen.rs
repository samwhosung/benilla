//! A capture photographs an image, not the window: the player-UI camera, the one camera that
//! writes the frame, renders into [`OffscreenFrame`] for the whole run, and every screenshot of the
//! primary window is pointed at that image. A covered macOS window gets no swapchain texture
//! (wgpu reports it occluded and bevy skips the frame), so a window shot of it settles on black.
//!
//! The image is the window's physical size and carries the window's scale factor, so the UI
//! camera's logical viewport, which Bevy UI lays out in, stays the window's.

use bevy::asset::RenderAssetUsages;
use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::ecs::lifecycle::Add;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::view::screenshot::Screenshot;
use bevy::window::{PrimaryWindow, WindowRef};

use crate::ui_pass::PlayerUiCamera;

/// The frame's format. The window's swapchain is an 8-bit sRGB surface (bevy picks
/// `Bgra8UnormSrgb` or `Rgba8UnormSrgb`, Metal's being `Bgra8UnormSrgb`), and the camera's main
/// texture is `Rgba8UnormSrgb`: the blit is then a byte copy, and the saved PNG, written as RGBA
/// from either, carries the bytes the window would show.
const FRAME_FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

/// The image the player-UI camera renders into during a capture.
#[derive(Resource)]
pub(crate) struct OffscreenFrame {
    image: Handle<Image>,
    /// The size the image was built at, in physical px: the resize gate.
    size: UVec2,
    /// The target the UI camera was last stamped with, which a screenshot must name exactly: Bevy
    /// keys a target's output on the image and the scale factor both.
    stamped: Option<ImageRenderTarget>,
}

/// A fresh frame at `size` physical px: a render attachment the screenshot reads back, with no
/// CPU copy.
fn new_frame(size: UVec2) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: size.x.max(1),
            height: size.y.max(1),
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        FRAME_FORMAT,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC;
    image
}

/// The window's physical size and scale factor, with the boot size when there is no window.
fn window_frame(windows: &Query<&Window, With<PrimaryWindow>>) -> (UVec2, f32) {
    windows.single().map_or((UVec2::new(1280, 720), 1.0), |w| {
        (
            UVec2::new(w.physical_width(), w.physical_height()).max(UVec2::ONE),
            w.resolution.scale_factor(),
        )
    })
}

fn setup_frame(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    windows: Query<&Window, With<PrimaryWindow>>,
) {
    let (size, _) = window_frame(&windows);
    commands.insert_resource(OffscreenFrame {
        image: images.add(new_frame(size)),
        size,
        stamped: None,
    });
}

/// Keep the frame at the window's physical size ($WOW_RESIZE, a display change) and the UI camera
/// on it with the window's scale factor. A resize builds a new asset and removes the old one, as
/// [`crate::world_backdrop`] does, so nothing keyed on the id keeps the retired texture.
fn track_frame(
    mut frame: ResMut<OffscreenFrame>,
    mut images: ResMut<Assets<Image>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    added: Query<(), Added<PlayerUiCamera>>,
    mut cameras: Query<&mut RenderTarget, With<PlayerUiCamera>>,
) {
    let (size, scale_factor) = window_frame(&windows);
    if size != frame.size {
        let retired = std::mem::replace(&mut frame.image, images.add(new_frame(size)));
        images.remove(&retired);
        frame.size = size;
    }
    let want = ImageRenderTarget {
        handle: frame.image.clone(),
        scale_factor,
    };
    if frame.stamped.as_ref() == Some(&want) && added.is_empty() {
        return;
    }
    for mut target in &mut cameras {
        *target = RenderTarget::Image(want.clone());
    }
    frame.stamped = Some(want);
}

/// Point a new screenshot of the primary window at the frame the UI camera renders, so every
/// shot in a capture run (the shutter's, a probe's, Print Screen) reads what was drawn.
fn redirect_window_shot(
    add: On<Add, Screenshot>,
    frame: Res<OffscreenFrame>,
    primary: Query<(), With<PrimaryWindow>>,
    mut shots: Query<&mut Screenshot>,
) {
    let Some(stamped) = frame.stamped.clone() else {
        return;
    };
    let Ok(mut shot) = shots.get_mut(add.entity) else {
        return;
    };
    let primary_window = match &shot.0 {
        RenderTarget::Window(WindowRef::Primary) => true,
        RenderTarget::Window(WindowRef::Entity(e)) => primary.contains(*e),
        _ => false,
    };
    if primary_window {
        shot.0 = RenderTarget::Image(stamped);
    }
}

/// Renders the capture's frame off-screen; added by [`super::CapturePlugin`] for a run that
/// screenshots, not for a perf probe, whose measurement includes the present.
pub(crate) struct OffscreenFramePlugin;

impl Plugin for OffscreenFramePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup_frame)
            // After the calls, which may resize the window this frame.
            .add_systems(Update, track_frame.after(crate::vm_pass::VmPass::End))
            .add_observer(redirect_window_shot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with_window(scale_factor: f32) -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>();
        let mut w = Window::default();
        w.resolution.set_scale_factor(scale_factor);
        let win = app.world_mut().spawn((w, PrimaryWindow)).id();
        app.add_systems(Startup, setup_frame)
            .add_systems(Update, track_frame)
            .add_observer(redirect_window_shot);
        let cam = app
            .world_mut()
            .spawn((PlayerUiCamera, RenderTarget::default()))
            .id();
        app.update();
        (app, win, cam)
    }

    fn stamped(app: &App, cam: Entity) -> ImageRenderTarget {
        match app.world().get::<RenderTarget>(cam) {
            Some(RenderTarget::Image(t)) => t.clone(),
            other => panic!("the UI camera must target the frame, not {other:?}"),
        }
    }

    fn image_size(app: &App, id: AssetId<Image>) -> UVec2 {
        app.world()
            .resource::<Assets<Image>>()
            .get(id)
            .expect("the camera's frame exists")
            .size()
    }

    /// The frame is the window's physical size, in an 8-bit sRGB format the screenshot can save,
    /// and the camera's target carries the window's factor, so its logical size is the window's.
    #[test]
    fn the_ui_camera_renders_into_a_window_sized_frame_at_the_windows_factor() {
        let (app, win, cam) = app_with_window(2.0);
        let target = stamped(&app, cam);
        let window = app.world().get::<Window>(win).unwrap();
        assert_eq!(
            target.scale_factor, 2.0,
            "the window's factor, not From's 1.0"
        );
        assert_eq!(
            image_size(&app, target.handle.id()),
            UVec2::new(window.physical_width(), window.physical_height())
        );
        let image = app
            .world()
            .resource::<Assets<Image>>()
            .get(target.handle.id())
            .unwrap();
        assert!(image.texture_descriptor.format.is_srgb());
        assert!(image
            .texture_descriptor
            .usage
            .contains(TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC));
    }

    /// A resize builds a new frame and removes the old, and a display change re-stamps the factor.
    #[test]
    fn the_frame_follows_a_resize_and_a_scale_change() {
        let (mut app, win, cam) = app_with_window(2.0);
        let before = stamped(&app, cam);
        app.world_mut()
            .get_mut::<Window>(win)
            .unwrap()
            .resolution
            .set(640.0, 400.0);
        app.update();
        let after = stamped(&app, cam);
        assert_ne!(before.handle.id(), after.handle.id());
        assert!(!app
            .world()
            .resource::<Assets<Image>>()
            .contains(before.handle.id()));
        assert_eq!(image_size(&app, after.handle.id()), UVec2::new(1280, 800));

        app.world_mut()
            .get_mut::<Window>(win)
            .unwrap()
            .resolution
            .set_scale_factor(1.0);
        app.update();
        let moved = stamped(&app, cam);
        assert_eq!(moved.scale_factor, 1.0, "the factor re-stamps on its own");
        assert_eq!(
            moved.handle.id(),
            after.handle.id(),
            "same physical size, same frame"
        );
    }

    /// A window shot names the camera's exact target, factor included, or Bevy reads back a
    /// texture no camera wrote; a shot of any other target is left alone.
    #[test]
    fn a_window_screenshot_reads_the_frame_the_camera_draws() {
        let (mut app, win, cam) = app_with_window(2.0);
        let primary = app.world_mut().spawn(Screenshot::primary_window()).id();
        let by_entity = app.world_mut().spawn(Screenshot::window(win)).id();
        let other = Handle::<Image>::default();
        let image_shot = app.world_mut().spawn(Screenshot::image(other.clone())).id();
        let want = stamped(&app, cam);
        let target = |app: &App, e: Entity| match &app.world().get::<Screenshot>(e).unwrap().0 {
            RenderTarget::Image(t) => t.clone(),
            other => panic!("a window shot must read the frame, not {other:?}"),
        };
        assert_eq!(target(&app, primary), want);
        assert_eq!(target(&app, by_entity), want);
        assert_eq!(target(&app, image_shot), ImageRenderTarget::from(other));
    }
}
