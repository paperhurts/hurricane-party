//! Everything that talks to the OS, and the only place `cfg(windows)` appears
//! (the same rule as the player's `src-tauri/src/platform/`).
//!
//! `Surface` is his window: transparent, always on top, never activated, and
//! clickable only where he is (#192, D156). It also says of the player's
//! window he is on whether it is minimised (on a Mac by the player's word,
//! `Spot::told`), and whether another window is in front of it under his feet
//! (D166).
//! `open_pipe` opens the player's pipes, `is_stream` says whether a name it
//! answered with is one, and `pipe_server` is its process, from its end of the
//! control pipe. `only_one` and `Leave` are what the player's box and a second
//! Cap'n go by (D157, D161). `run` is the message loop, calling back on a
//! timer. `work_areas` is each monitor minus its taskbar.
//!
//! All of it in the units of the player's layout: physical pixels, and on a
//! Mac points (D247), where `Surface::density` says how many pixels he is to
//! be drawn with in each.

#[cfg(windows)]
mod windows_impl;
#[cfg(windows)]
use windows_impl as imp;

/// The sockets, the lock and the asking to leave, alike on both.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod session;

#[cfg(target_os = "linux")]
mod x11_impl;
#[cfg(target_os = "linux")]
use x11_impl as imp;

#[cfg(target_os = "macos")]
mod mac_impl;
#[cfg(target_os = "macos")]
use mac_impl as imp;

/// What opens one of the player's pipes here, for the tests that answer with
/// one as the player would.
#[cfg(test)]
pub use imp::endpoint;
pub use imp::{init, is_stream, only_one, open_pipe, pipe_server, run, work_areas, Leave, Surface};

/// The folder the packs he ships with are in, when his program is in `beside`:
/// the same one. A Mac's app keeps what is not a program in a folder of its
/// own, next to the programs' (D286).
pub fn packs_folder(beside: &std::path::Path) -> std::path::PathBuf {
    if cfg!(target_os = "macos") {
        beside.with_file_name("Resources")
    } else {
        beside.into()
    }
}
