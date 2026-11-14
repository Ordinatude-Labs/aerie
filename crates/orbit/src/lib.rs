//! Aerie's optional orbit rendering.
//!
//! Two backends share this crate:
//!
//! * the `aerie-orbit` binary's own GL window, behind the `gl` feature; and
//! * an offscreen frame the desktop can draw behind its Slint labels, also behind `gl`.
//!
//! The scene parser, the camera, and the vertex layout live in modules that build without a
//! graphics context, so a test needs no display.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod scene;
pub mod view;

#[cfg(feature = "gl")]
pub mod offscreen;
