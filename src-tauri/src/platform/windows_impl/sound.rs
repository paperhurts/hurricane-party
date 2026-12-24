//! The name and icon of the app's sound in Windows' volume list (D232).
//!
//! Windows keeps one volume, one name and one icon for each sound session. A
//! session with no name is listed under the description of the program it
//! belongs to, which for a webview's sound is the engine's. Any program of
//! the same person may name one, and the name goes when the session does.

use super::job;
use windows::core::{Interface, Result, HSTRING, PWSTR};
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

/// COM, for as long as this thread is asking it something.
struct Com;

impl Com {
    fn begin() -> Result<Com> {
        // SAFETY: ended once, on this thread, in `drop`.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        Ok(Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: begun in `begin`, on this thread: the type is made and
        // dropped in `name` and goes nowhere.
        unsafe { CoUninitialize() };
    }
}

/// Name every session of the engine's on every output that is on. Whether
/// there was one, and all of them have the name now.
pub fn name(engine: u32, name: &str) -> Result<bool> {
    let _com = Com::begin()?;
    // The program's own icon, the first in it.
    let icon = std::env::current_exe().map(|exe| format!("{},0", exe.display()));
    let mut named = None;
    // SAFETY: COM calls on interfaces this function holds, on the thread COM
    // was begun on, and all let go of before it is ended.
    let outputs = unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?
    };
    // SAFETY: as above.
    for i in 0..unsafe { outputs.GetCount()? } {
        // An output can go while it is asked: the others are still looked at.
        // SAFETY: as above.
        let Ok(sessions) = unsafe { outputs.Item(i) }.and_then(|o| engines(&o, engine)) else {
            continue;
        };
        for session in sessions {
            let done = give(&session, name, icon.as_deref().ok()).is_ok();
            named = Some(named.unwrap_or(true) && done);
        }
    }
    Ok(named.unwrap_or(false))
}

/// The engine's sessions on one output. Its sound comes from a program it
/// has started for that, so by parent; another app's engine has its own.
fn engines(output: &IMMDevice, engine: u32) -> Result<Vec<IAudioSessionControl2>> {
    let mut found = Vec::new();
    // SAFETY: as in `name`.
    unsafe {
        let manager: IAudioSessionManager2 = output.Activate(CLSCTX_ALL, None)?;
        let all = manager.GetSessionEnumerator()?;
        for i in 0..all.GetCount()? {
            let Ok(session) = all
                .GetSession(i)
                .and_then(|s| s.cast::<IAudioSessionControl2>())
            else {
                continue;
            };
            let gone = session
                .GetState()
                .is_ok_and(|s| s == AudioSessionStateExpired);
            let ours = session
                .GetProcessId()
                .is_ok_and(|pid| pid == engine || job::is_helper(engine, pid));
            if ours && !gone {
                found.push(session);
            }
        }
    }
    Ok(found)
}

/// Set only where it is not: each time tells every program that shows the
/// list.
fn give(session: &IAudioSessionControl2, name: &str, icon: Option<&str>) -> Result<()> {
    // SAFETY: as in `name`. The strings outlive the calls, which copy them,
    // and no context is given, which the calls allow.
    unsafe {
        if text(session.GetDisplayName()?) == name {
            return Ok(());
        }
        if let Some(icon) = icon {
            session.SetIconPath(&HSTRING::from(icon), std::ptr::null())?;
        }
        // Last, since it is what says that both are done.
        session.SetDisplayName(&HSTRING::from(name), std::ptr::null())
    }
}

/// A string COM has handed over, read and freed.
///
/// # Safety
/// `s` came from a call that leaves the freeing to its caller, or is null.
unsafe fn text(s: PWSTR) -> String {
    if s.is_null() {
        return String::new();
    }
    // SAFETY: the caller's word, above.
    unsafe {
        let read = String::from_utf16_lossy(s.as_wide());
        CoTaskMemFree(Some(s.0.cast()));
        read
    }
}
