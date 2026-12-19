//! The movement physics of 1.12.1 (benilla-re `systems/collision/`): the per-frame mover, the
//! kinematics, gravity and falling, and the swept resolution of the box-over-pyramid volume
//! against the world.
//!
//! Taken from benilla-re's `crates/collision` (`benilla-re-collision`) at commit
//! `1a979718cd182cbf413a0992b806ab6d896da511`, where every function is difftested bit for bit
//! against the exe; the cmath primitives it calls are in [`cmath`]. Change a function here only
//! together with its benilla-re original, so the two stay one transcription.
//!
//! Each function transcribes one client function, or one stretch of one, with the fields and the
//! callees' results it reads as arguments. The x87 runs at 53-bit precision, so an operation
//! rounds to `f64` and an `fstp dword` store to `f32`: an `f64` operation with a final `as f32`.

#![forbid(unsafe_code)]

pub mod assemble;
pub mod capsule;
pub mod carrier_sweep;
pub mod cmath;
pub mod frame_transform;
pub mod gravity_fall;
pub mod move_arc;
pub mod move_integrate;
pub mod move_setters;
pub mod mover;
pub mod mover_steps;
pub mod resolve_clip;
pub mod resolve_entry;
pub mod resolve_fall;
pub mod resolve_fallstep;
pub mod resolve_integrator;
pub mod resolve_modes;
pub mod resolve_multipass;
pub mod resolve_query;
pub mod resolve_slope;
pub mod resolve_state;
pub mod resolve_substep;
pub mod resolve_toolkit;
pub mod resolve_walk;
pub mod resolve_walkmode;
pub mod spline_follow;
pub mod transport_facing;
