//! Windows' text size (Settings, Accessibility), and the classic pages drawn
//! without it (D275).

use std::sync::OnceLock;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller, ICoreWebView2Controller3,
};
use windows::core::{Interface, Result, BOOL};
use windows::Foundation::TypedEventHandler;
use windows::UI::ViewManagement::UISettings;

/// Call `changed`, on a thread of Windows' own, when the person sets another
/// text size.
pub fn watch(changed: Box<dyn Fn() + Send + Sync>) -> Result<()> {
    /// Windows stops telling once the one that asked is let go.
    static ASKED: OnceLock<UISettings> = OnceLock::new();
    let settings = UISettings::new()?;
    settings.TextScaleFactorChanged(&TypedEventHandler::new(move |_, _| {
        changed();
        Ok(())
    }))?;
    let _ = ASKED.set(settings);
    Ok(())
}

/// Have a page drawn at `scale`, its window's own.
///
/// Left to itself the engine draws at the scale of the window's display times
/// the text size. At 100 % the two are one, and it is left to itself: it goes
/// with the window from display to display, as it always has. At any other
/// size it is told, and stays at what it was told until it is told again.
///
/// On the thread the webview lives on.
pub fn leave_out(controller: &ICoreWebView2Controller, scale: f64) -> Result<()> {
    let page: ICoreWebView2Controller3 = controller.cast()?;
    let to_itself = UISettings::new()?.TextScaleFactor()? == 1.0;
    let mut is = BOOL::default();
    // SAFETY: the webview's own interface, on its own thread; the one value
    // written to outlives the call.
    unsafe {
        page.ShouldDetectMonitorScaleChanges(&mut is)?;
        if is.as_bool() != to_itself {
            page.SetShouldDetectMonitorScaleChanges(to_itself)?;
        }
        if !to_itself {
            page.SetRasterizationScale(scale)?;
        }
    }
    Ok(())
}
