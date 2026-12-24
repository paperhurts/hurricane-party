//! Every window's webview is begun here, so all of them ask the engine for the
//! same thing (D231).

use tauri::{AppHandle, WebviewUrl, WebviewWindowBuilder, Wry};

/// What WebView2 is started with. The windows share one browser, which will
/// not start for a window that asks for other switches than the ones before
/// it, so the library's in `tauri.conf.json`, the first, are these too.
/// Nothing on Linux.
///
/// Given, they stand in for wry's own, so those are said again: the first
/// three features off, and a page that may play with no click before it. The
/// last feature is the engine's handling of the media keys, which the app
/// takes itself (`media_keys`).
const SWITCHES: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,\
                        HardwareMediaKeyHandling --autoplay-policy=no-user-gesture-required";

/// A window for one of the app's own pages, still to be built.
pub fn window<'a>(
    app: &'a AppHandle,
    label: &str,
    page: &str,
) -> WebviewWindowBuilder<'a, Wry, AppHandle> {
    WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .additional_browser_args(SWITCHES)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window with other switches than the first does not open at all.
    #[test]
    fn the_configs_windows_ask_for_the_same() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let windows = conf["app"]["windows"].as_array().unwrap();
        assert!(!windows.is_empty());
        for w in windows {
            assert_eq!(w["additionalBrowserArgs"], SWITCHES, "{}", w["label"]);
        }
    }

    /// The same for one built past `window`: it would work alone and fail
    /// beside the others.
    #[test]
    fn no_window_is_built_anywhere_else() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut folders = vec![src];
        let mut read = 0;
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !path.ends_with("webview.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for way in [
                        "WindowBuilder::new",
                        "WindowBuilder::from_config",
                        "WebviewWindow::builder",
                    ] {
                        assert!(!text.contains(way), "{way} in {}", path.display());
                    }
                    read += 1;
                }
            }
        }
        assert!(read > 20, "only {read} files read");
    }
}
