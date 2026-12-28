//! Keeping the Mac awake for a download (D264). One left alone goes to sleep
//! after a minute or a few, and a download that nobody watches with it.

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

/// Held for as long as an idle Mac is to stay awake. The screen goes dark as
/// it would, and a lid that is shut still puts the Mac to sleep.
pub struct Awake(Retained<ProtocolObject<dyn NSObjectProtocol>>);

// SAFETY: a token that is only kept and given back, and NSProcessInfo takes
// it on any thread.
unsafe impl Send for Awake {}
// SAFETY: there is nothing to do with one but to drop it.
unsafe impl Sync for Awake {}

impl Awake {
    /// `why` is what `pmset -g assertions` lists it under.
    pub fn new(why: &str) -> Awake {
        let options = NSActivityOptions::UserInitiated;
        let why = NSString::from_str(why);
        Awake(NSProcessInfo::processInfo().beginActivityWithOptions_reason(options, &why))
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: the token `beginActivity` gave, given back once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real thing, as the system lists it.
    #[test]
    fn the_mac_is_kept_awake_until_it_is_let_go() {
        let why = format!("hurricane-party test {}", std::process::id());
        let listed = || {
            let out = std::process::Command::new("/usr/bin/pmset")
                .args(["-g", "assertions"])
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.lines()
                .any(|l| l.contains(&why) && l.contains("PreventUserIdleSystemSleep"))
        };
        let held = Awake::new(&why);
        assert!(listed(), "not held");
        std::thread::spawn(move || drop(held)).join().unwrap();
        assert!(!listed(), "never let go");
    }
}
