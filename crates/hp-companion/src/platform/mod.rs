//! Everything that talks to the OS, and the only place `cfg(windows)` appears
//! (the same rule as the player's `src-tauri/src/platform/`).
//!
//! `Surface` is his window: transparent, always on top, never activated, and
//! clickable only where he is (#192, D156). It also asks the OS what the
//! layout cannot about the player's window he is on: whether it is minimised,
//! and whether another window is in front of it under his feet (D166).
//! `open_pipe` opens the player's pipes, `is_stream` says whether a name it
//! answered with is one, and `pipe_server` is its process, from its end of the
//! control pipe. `only_one` and `Leave` are what the player's box and a second
//! Cap'n go by (D157, D161). `run` is the message loop, calling back on a
//! timer. `work_areas` is each monitor minus its taskbar, in physical pixels.
//!
//! Windows and Linux (X11, D241) are done; for macOS there is a stub that
//! draws nothing until #187 gets there.

#[cfg(windows)]
mod windows_impl;
#[cfg(windows)]
use windows_impl as imp;

#[cfg(target_os = "linux")]
mod x11_impl;
#[cfg(target_os = "linux")]
use x11_impl as imp;

#[cfg(not(any(windows, target_os = "linux")))]
mod stub;
#[cfg(not(any(windows, target_os = "linux")))]
use stub as imp;

/// What opens one of the player's pipes here, for the tests that answer with
/// one as the player would.
#[cfg(test)]
pub use imp::endpoint;
pub use imp::{init, is_stream, only_one, open_pipe, pipe_server, run, work_areas, Leave, Surface};
