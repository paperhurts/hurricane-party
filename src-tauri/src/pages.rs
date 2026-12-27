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
//!
//! And that it shows one at all (D254): see [`ask_again`].

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use tauri::plugin::TauriPlugin;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Manager, Runtime};
use url::Url;

use crate::platform;
use crate::wm;

/// The windows whose page has begun to load.
#[derive(Default)]
struct Begun(Mutex<BTreeSet<String>>);

pub fn own_pages_only<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("own-pages")
        .setup(|app, _| {
            app.manage(Begun::default());
            Ok(())
        })
        .on_page_load(|webview, page| {
            if page.event() == PageLoadEvent::Started {
                let begun = webview.state::<Begun>();
                begun.0.lock().unwrap().insert(webview.label().into());
            }
        })
        .on_navigation(|webview, to| {
            let dev_server = webview.config().build.dev_url.as_ref();
            may_go(webview.label(), to, &home(dev_server, tauri::is_dev()))
        })
        .build()
}

/// Where the app's pages are: the dev server in a dev build, and in the app
/// itself otherwise. The build that ships has the dev server's address in it
/// too, so there being one does not say which of the two this is.
fn home(dev_server: Option<&Url>, is_dev: bool) -> Url {
    match dev_server {
        Some(at) if is_dev => at.clone(),
        _ => Url::parse(platform::platform().own_pages()).expect("a constant"),
    }
}

/// D254: on macOS 15 a page asked for at the same time as others can be left
/// for good before it begins, and its window is blank (D246). So a while after
/// the launch, one that has not begun has its process ended, without which
/// WebKit does not start it afresh, and is asked for again. Nothing where that
/// does not happen.
///
/// Where it goes is worked out here and not asked of the webview: one that has
/// never begun has no address, and wry panics on that.
pub fn ask_again(app: &AppHandle) {
    let p = platform::platform();
    if !p.pages_can_hang() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let home = home(app.config().build.dev_url.as_ref(), tauri::is_dev());
        for _ in 0..5 {
            std::thread::sleep(Duration::from_secs(2));
            let late = not_begun(&app.state::<Begun>().0.lock().unwrap());
            if late.is_empty() {
                return;
            }
            for (label, page) in late {
                let Some(w) = app.get_webview_window(label) else {
                    continue;
                };
                eprintln!("pages: {label}'s has not begun; asking for it again");
                p.end_page(&w);
                if let Err(e) = w.navigate(page_at(&home, page)) {
                    eprintln!("pages: {label}'s could not be asked for: {e}");
                }
            }
        }
    });
}

/// Of the windows there are from the launch on, those whose page has not begun,
/// with the page.
fn not_begun(begun: &BTreeSet<String>) -> Vec<(&'static str, &'static str)> {
    let classic = wm::CLASSIC.map(|id| (wm::label_of(id), wm::entry_of(id)));
    std::iter::once(("library", "index.html"))
        .chain(classic)
        .filter(|(label, _)| !begun.contains(*label))
        .collect()
}

fn page_at(home: &Url, page: &str) -> Url {
    home.join(page).expect("one of ours")
}

/// What Tauri is answered when `window` is sent to an address.
fn may_go(window: &str, to: &Url, home: &Url) -> bool {
    let ok = is_own_page(to, home);
    if !ok {
        // The scheme and no more: the rest can be a path on the disk.
        eprintln!("pages: {window} was refused a {}: page", to.scheme());
    }
    ok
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
        may_go("main", &Url::parse(to).unwrap(), &Url::parse(home).unwrap())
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
    fn a_page_is_asked_for_again_at_its_own_address() {
        for home in [WINDOWS, LINUX, DEV] {
            let at = Url::parse(home).unwrap();
            for (_, page) in not_begun(&BTreeSet::new()) {
                let to = page_at(&at, page);
                assert_eq!(to.as_str(), format!("{home}/{page}"));
                assert!(is_own_page(&to, &at), "{to}");
            }
        }
    }

    #[test]
    fn only_a_page_that_has_not_begun_is_asked_for_again() {
        let late = |begun: &[&str]| -> Vec<&str> {
            let begun = begun.iter().map(|l| l.to_string()).collect();
            not_begun(&begun).into_iter().map(|(l, _)| l).collect()
        };
        assert_eq!(late(&[]), ["library", "main", "eq", "playlist"]);
        assert_eq!(late(&["library", "eq", "video"]), ["main", "playlist"]);
        assert!(late(&["library", "main", "eq", "playlist"]).is_empty());
    }

    /// The library's is the one page the config names, by naming none.
    #[test]
    fn the_librarys_page_is_the_one_a_window_has_by_default() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let windows = conf["app"]["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["label"], "library");
        assert!(windows[0]["url"].is_null());
    }

    #[test]
    fn the_pages_are_on_the_dev_server_in_a_dev_build_and_in_the_app_otherwise() {
        let dev = Url::parse(DEV).unwrap();
        let at = |server, is_dev| {
            let home = home(server, is_dev);
            home.as_str().trim_end_matches('/').to_string()
        };
        assert_eq!(at(Some(&dev), true), DEV);
        // The first is the build that ships, whose config names it too.
        for in_the_app in [at(Some(&dev), false), at(None, false), at(None, true)] {
            assert!(
                [WINDOWS, LINUX].contains(&in_the_app.as_str()),
                "{in_the_app}"
            );
        }
    }
}
