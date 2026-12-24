//! Windows' media controls (D231): the media keys, the player in the volume
//! flyout and on the lock screen. Every `unsafe` call of it is here.

use crate::platform::{MediaControls, MediaKey, NowPlaying};
use windows::core::{factory, Ref, Result, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton as Button,
    SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;

pub struct Controls(SystemMediaTransportControls);

/// Take the controls for a window, which lives as long as the app does.
/// `pressed` is called on a thread of Windows' own.
pub fn take(w: HWND, pressed: Box<dyn Fn(MediaKey) + Send + Sync>) -> Result<Controls> {
    let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
    // SAFETY: a window of this process, asked for on the thread that made it.
    let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(w)? };
    // Out of sight until there is a track.
    controls.SetIsEnabled(false)?;
    controls.SetIsPlayEnabled(true)?;
    controls.SetIsPauseEnabled(true)?;
    controls.SetIsStopEnabled(true)?;
    controls.SetIsNextEnabled(true)?;
    controls.SetIsPreviousEnabled(true)?;
    controls.ButtonPressed(&TypedEventHandler::new(
        move |_, args: Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
            let key = match args.ok()?.Button()? {
                Button::Play => MediaKey::Play,
                Button::Pause => MediaKey::Pause,
                Button::Stop => MediaKey::Stop,
                Button::Next => MediaKey::Next,
                Button::Previous => MediaKey::Previous,
                _ => return Ok(()),
            };
            pressed(key);
            Ok(())
        },
    ))?;
    Ok(Controls(controls))
}

impl Controls {
    fn try_show(&self, now: Option<&NowPlaying>) -> Result<()> {
        let Some(now) = now else {
            return self.0.SetIsEnabled(false);
        };
        let display = self.0.DisplayUpdater()?;
        // Music for a video too: it is the kind that has an artist's line.
        display.SetType(MediaPlaybackType::Music)?;
        let words = display.MusicProperties()?;
        words.SetTitle(&HSTRING::from(now.title.as_str()))?;
        words.SetArtist(&HSTRING::from(now.artist.as_str()))?;
        display.Update()?;
        self.0.SetPlaybackStatus(if now.playing {
            MediaPlaybackStatus::Playing
        } else {
            MediaPlaybackStatus::Paused
        })?;
        self.0.SetIsEnabled(true)
    }
}

impl MediaControls for Controls {
    fn show(&self, now: Option<&NowPlaying>) {
        if let Err(e) = self.try_show(now) {
            eprintln!("media keys: Windows did not take what is playing: {e}");
        }
    }
}
