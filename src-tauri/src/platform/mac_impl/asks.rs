//! Escape in a question of the dialog plugin's (D282). AppKit gives that key
//! to a button called Cancel and to no other, and the app's safe answers are
//! named for what they do: Keep (D83), Keep going.

use objc2::rc::Retained;
use objc2_app_kit::{NSAlertSecondButtonReturn, NSButton, NSWindow};
use objc2_foundation::NSString;

const ESCAPE: &str = "\u{1b}";

/// The plugin's questions have two answers, and the second is the one that
/// does nothing. An alert tags its buttons with what it returns for them, so
/// the second is known by that in the window it is shown in.
pub fn second_is_escape(w: &NSWindow) {
    let no = if w.isSheet() { second_of(w) } else { None };
    if let Some(no) = no.filter(|no| no.keyEquivalent().is_empty()) {
        no.setKeyEquivalent(&NSString::from_str(ESCAPE));
    }
}

fn second_of(w: &NSWindow) -> Option<Retained<NSButton>> {
    w.contentView()?
        .viewWithTag(NSAlertSecondButtonReturn)?
        .downcast()
        .ok()
}
