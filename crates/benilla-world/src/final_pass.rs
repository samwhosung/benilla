//! Where a colour lane's final pass lands, for the FFXGlow combine ([`crate::ffx_glow`]) and the UI
//! gamma decode (`benilla_app::ui_gamma`): a [`CameraOutputMode::Write`] camera's ping-pong, which
//! bevy's `upscaling` blit then copies to the target, honouring a bake's clear colour and viewport.
//! A [`CameraOutputMode::Skip`] camera has no final pass: bevy gives it no output texture, and a
//! window no `Write` camera targets gets no swapchain texture at all, so nothing presents. A world
//! view the UI camera claims (`ffx_glow::FfxBackdrop`) resolves none either: its combine is the
//! first draw of that camera's main pass.

use bevy::camera::CameraOutputMode;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::{
    Operations, RenderPassColorAttachment, TextureFormat, TextureView,
};
use bevy::render::view::ViewTarget;

/// One final pass's source and destination for one view: [`Self::format`] at prepare for the
/// pipeline, [`Self::resolve`] in the node for the pass.
pub struct FinalPassTarget<'a> {
    /// The finished main texture the pass reads.
    pub source: &'a TextureView,
    /// The other main texture, which the blit copies out.
    pub destination: RenderPassColorAttachment<'a>,
}

impl<'a> FinalPassTarget<'a> {
    /// The format the final pass renders in, which its pipeline is specialised on; `None` for a
    /// `Skip` view, which has no final pass.
    pub fn format(output_mode: &CameraOutputMode, target: &ViewTarget) -> Option<TextureFormat> {
        match output_mode {
            CameraOutputMode::Skip => None,
            CameraOutputMode::Write { .. } => Some(target.main_texture_format()),
        }
    }

    /// Resolve a view's final pass target, `None` as for [`Self::format`]. Call once per view per
    /// frame: it takes the view's post-process write, which flips the main texture.
    pub fn resolve(camera: &'a ExtractedCamera, target: &'a ViewTarget) -> Option<Self> {
        match camera.output_mode {
            CameraOutputMode::Skip => None,
            CameraOutputMode::Write { .. } => {
                let post = target.post_process_write();
                Some(Self {
                    source: post.source,
                    destination: RenderPassColorAttachment {
                        view: post.destination,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations::default(),
                    },
                })
            }
        }
    }
}
