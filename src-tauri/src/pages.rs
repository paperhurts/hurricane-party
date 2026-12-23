//! What a window may show: the app's own pages, and nothing else (D219).
//!
//! A webview goes wherever it is sent, and what sends it need not be ours. A
//! file or a link dropped on a page that says nothing about drops is one the
//! browser may open in the page's place, and then the window is a bare file
//! with no way back. The pages refuse the drop (`src/lib/drops.ts`); this is
//! the rule behind them, and it holds for whatever else tries.
//!
//! A plugin and not a handler on each builder, because Tauri asks every
//! plugin about every webview: the library, which `tauri.conf.json` makes and
//! no builder here does, and any window added later by someone who has not
//! read this.

use tauri::plugin::TauriPlugin;
use tauri::{Manager, Runtime};
use url::Url;

pub fn own_pages_only<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("own-pages")
        .on_navigation(|webview, to| {
            let ok = is_own_page(to, &home(webview.config().build.dev_url.as_ref()));
            if !ok {
                // The scheme and no more: the rest can be a path on the disk.
                eprintln!(
                    "pages: {} was refused a {}: page",
                    webview.label(),
                    to.scheme()
                );
            }
            ok
        })
        .build()
}

/// Where the app's pages are: the dev server in a dev build, and in the app
/// itself otherwise.
fn home(dev_server: Option<&Url>) -> Url {
    match dev_server {
        Some(at) if tauri::is_dev() => at.clone(),
        _ => Url::parse(crate::platform::platform().own_pages()).expect("a constant"),
    }
}

/// Whether an address is one of the pages at `home`. A reload is, being the
/// address the page already has. The app's other files are not: a picture
/// opened in a page's place leaves the window as stuck as any other.
///
/// Compared by its parts, since the origin of an address like `tauri://` is
/// opaque and never equals even itself.
fn is_own_page(to: &Url, home: &Url) -> bool {
    to.scheme() == home.scheme()
        && to.host_str() == home.host_str()
        && to.port_or_known_default() == home.port_or_known_default()
        && (matches!(to.path(), "" | "/") || to.path().ends_with(".html"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS: &str = "http://tauri.localhost";
    const LINUX: &str = "tauri://localhost";
    const DEV: &str = "http://localhost:1420";

    fn own(to: &str, home: &str) -> bool {
        is_own_page(&Url::parse(to).unwrap(), &Url::parse(home).unwrap())
    }

    #[test]
    fn every_page_the_app_has_is_its_own_wherever_they_are_served_from() {
        for home in [WINDOWS, LINUX, DEV] {
            assert!(own(home, home), "{home}");
            for page in [
                "",
                "index.html",
                "main.html",
                "video.html?id=12",
                "root.html",
                "settings.html#top",
            ] {
                let to = format!("{home}/{page}");
                assert!(own(&to, home), "{to}");
            }
        }
    }

    #[test]
    fn nothing_else_is() {
        for home in [WINDOWS, LINUX, DEV] {
            for to in [
                // What a drop would open.
                "file:///music/a.mp3",
                "file:///pages/main.html",
                "https://example.com/",
                "http://example.com/main.html",
                "data:text/html,hello",
                "blob:http://tauri.localhost/0b9c",
                "about:blank",
                "javascript:alert(1)",
                // The app's own, and not its pages.
                "http://asset.localhost/a.jpg",
                "asset://localhost/a.jpg",
                "http://ipc.localhost/probe_url",
                "http://127.0.0.1:1420/main.html",
                // Dressed up as one.
                "https://tauri.localhost/main.html",
                "http://tauri.localhost.example.com/main.html",
                "http://tauri.localhost@example.com/main.html",
                "http://tauri.localhost:8080/main.html",
                "http://localhost/main.html",
                "http://localhost:1421/main.html",
                "tauri://example.com/main.html",
                "asset://localhost/main.html",
                "file://tauri.localhost/main.html",
            ] {
                assert!(!own(to, home), "{to} at {home}");
            }
            let picture = format!("{home}/assets/skin.png");
            assert!(!own(&picture, home), "{picture}");
        }
        // Each home is the only one there is.
        for (to, home) in [
            (DEV, WINDOWS),
            (DEV, LINUX),
            (WINDOWS, DEV),
            (LINUX, WINDOWS),
        ] {
            assert!(!own(to, home), "{to} at {home}");
        }
    }

    #[test]
    fn with_no_dev_server_the_pages_are_in_the_app() {
        let at = home(None);
        assert!([WINDOWS, LINUX].contains(&at.as_str().trim_end_matches('/')));
    }
}
