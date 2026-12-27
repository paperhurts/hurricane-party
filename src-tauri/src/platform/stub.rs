//! Non-Windows stub.
//!
//! The project is Windows-first and the window engine is not expected to run
//! anywhere else yet. This exists so `cargo test` and any future port compile
//! without `#[cfg(windows)]` leaking into the callers — it is a compile target,
//! not a supported platform.

use super::{DiskSpace, NativeWindow, ProcessTree, TreeEvent, TreeWatch, Volume, WindowPlatform};

pub struct StubPlatform;

/// Elsewhere `CommandChild::kill`, which the caller always runs too, is what
/// there is.
struct Unheld;

impl ProcessTree for Unheld {
    fn end(&self) {}
}

impl WindowPlatform for StubPlatform {
    fn assert_dpi_aware(&self) -> String {
        "n/a (non-Windows)".to_string()
    }

    fn owner_of(&self, _w: NativeWindow) -> NativeWindow {
        NativeWindow::NONE
    }

    fn set_owner(&self, _w: NativeWindow, _owner: NativeWindow) -> NativeWindow {
        NativeWindow::NONE
    }

    fn raise_no_activate(&self, _w: NativeWindow) {}

    #[cfg(target_os = "macos")]
    fn cursor_pos(&self) -> (i32, i32) {
        super::mac::cursor_pos()
    }

    #[cfg(not(target_os = "macos"))]
    fn cursor_pos(&self) -> (i32, i32) {
        (0, 0)
    }

    fn set_topmost(&self, _w: NativeWindow, _on: bool) {}

    fn is_minimized(&self, _w: NativeWindow) -> bool {
        false
    }

    fn restore_no_activate(&self, _w: NativeWindow) {}

    fn show_minimized_no_activate(&self, _w: NativeWindow) {}

    fn hold_tree(&self, _pid: u32) -> Box<dyn ProcessTree> {
        Box::new(Unheld)
    }

    fn ask_companion_to_leave(&self) {}

    fn companion_is_running(&self) -> bool {
        false
    }

    fn run_quiet(
        &self,
        exe: &std::path::Path,
        args: &[&std::ffi::OsStr],
    ) -> std::io::Result<std::process::Output> {
        std::process::Command::new(exe)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
    }

    fn spawn_quiet(
        &self,
        exe: &std::path::Path,
        args: &[&str],
    ) -> std::io::Result<std::process::Child> {
        std::process::Command::new(exe)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    }

    fn open_folder(&self, _path: &std::path::Path) -> Result<(), String> {
        Err("opening a folder is not supported on this platform".into())
    }

    // Elsewhere the library notices a folder when its root is clicked (D95).
    fn watch_tree(
        &self,
        _root: &std::path::Path,
        _on_event: Box<dyn FnMut(TreeEvent) + Send>,
    ) -> Result<TreeWatch, String> {
        Err("watching a folder is not supported on this platform".into())
    }

    fn in_use(&self, _path: &std::path::Path) -> bool {
        false
    }

    // Elsewhere the meter shows what the library takes and no drive.
    fn disk_space(&self, _path: &std::path::Path) -> Option<DiskSpace> {
        None
    }

    // Elsewhere a root on a drive that comes back somewhere else is added
    // again by hand.
    fn volume_of(&self, _path: &std::path::Path) -> Option<Volume> {
        None
    }

    fn mounts_of(&self, _id: &str) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}
