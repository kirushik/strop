//! What the desktop asks of every window: its buttons where the writer is
//! used to them, and less motion for those who asked for less.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Window, WindowButton};

/// The window buttons, by side of the titlebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Buttons {
    pub left: Vec<WindowButton>,
    pub right: Vec<WindowButton>,
}

/// The buttons this window should wear. None on macOS, which draws its own.
pub fn buttons(window: &Window, cx: &App) -> Buttons {
    if cfg!(target_os = "macos") {
        return Buttons { left: Vec::new(), right: Vec::new() };
    }
    let can = window.window_controls();
    // Only Linux desktops have an order to report.
    let layout = cx.button_layout().map(|layout| (layout.left, layout.right));
    arrange(layout, is_gnome(), |button| match button {
        WindowButton::Minimize => can.minimize,
        WindowButton::Maximize => can.maximize,
        WindowButton::Close => true,
    })
}

/// The order GPUI reports is GNOME's own setting, and other desktops can
/// answer with GNOME's untouched default: a lone close button. Only GNOME
/// means it when a button is left out.
fn is_gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|names| names.split(':').any(|name| name.eq_ignore_ascii_case("gnome")))
}

/// Does this desktop keep its close button on the left? Asked by the sheets,
/// which wear no other button.
pub fn close_on_left(cx: &App) -> bool {
    cx.button_layout()
        .is_some_and(|layout| layout.left.contains(&Some(WindowButton::Close)))
}

type Side = [Option<WindowButton>; gpui::MAX_BUTTONS_PER_SIDE];

fn arrange(
    layout: Option<(Side, Side)>,
    complete: bool,
    works: impl Fn(WindowButton) -> bool,
) -> Buttons {
    use WindowButton::{Close, Maximize, Minimize};
    let (left, right) =
        layout.unwrap_or(([None; 3], [Some(Minimize), Some(Maximize), Some(Close)]));
    let side = |side: Side| side.into_iter().flatten().collect::<Vec<_>>();
    let (mut left, mut right) = (side(left), side(right));
    if !complete {
        // What is missing joins the close button, on its inner side.
        let missing = [Minimize, Maximize]
            .into_iter()
            .filter(|b| !left.contains(b) && !right.contains(b))
            .collect::<Vec<_>>();
        if left.contains(&Close) {
            left.extend(missing);
        } else {
            let at = right.iter().position(|b| *b == Close).unwrap_or(right.len());
            right.splice(at..at, missing);
        }
    }
    left.retain(|b| works(*b));
    right.retain(|b| works(*b));
    Buttons { left, right }
}

/// The system's own "reduce motion" setting, as last heard.
static REDUCES_MOTION: AtomicBool = AtomicBool::new(false);

/// Has the writer asked the whole system for less motion?
pub fn reduces_motion() -> bool {
    REDUCES_MOTION.load(Ordering::Relaxed)
}

/// Ask the system about motion: when a window opens, and each time it comes
/// back to the front, since the setting is changed in some other window.
pub fn ask_about_motion(cx: &App) {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        // Only the newest question's answer counts.
        use std::sync::atomic::AtomicUsize;
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let mine = ASKED.fetch_add(1, Ordering::Relaxed) + 1;
        cx.spawn(async move |cx| {
            let answer = cx.background_executor().spawn(portal_reduces_motion()).await;
            // No portal, no answer: keep the last one.
            if let Some(reduces) = answer
                && ASKED.load(Ordering::Relaxed) == mine
            {
                REDUCES_MOTION.store(reduces, Ordering::Relaxed);
            }
        })
        .detach();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
        REDUCES_MOTION
            .store(workspace.accessibilityDisplayShouldReduceMotion(), Ordering::Relaxed);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
        };
        let _ = cx;
        let mut animates: windows_sys::core::BOOL = 1;
        // SAFETY: this query writes one BOOL through the pointer.
        let answered = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animates).cast(), 0,
            )
        };
        if answered != 0 {
            REDUCES_MOTION.store(animates == 0, Ordering::Relaxed);
        }
    }
}

/// Two switches ask for the same thing: the desktop-neutral key, and GNOME's
/// older "animations". Either is enough, since a new GNOME answers the first
/// with "no preference" even when the second is off.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
async fn portal_reduces_motion() -> Option<bool> {
    use ashpd::desktop::settings::{ReducedMotion, Settings};
    let settings = Settings::new().await.ok()?;
    let reduced = settings.reduced_motion().await.ok().map(|m| m == ReducedMotion::ReducedMotion);
    let still = settings
        .read::<bool>("org.gnome.desktop.interface", "enable-animations")
        .await
        .ok()
        .map(|animates| !animates);
    either(reduced, still)
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn either(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (None, None) => None,
        _ => Some(a == Some(true) || b == Some(true)),
    }
}

#[cfg(test)]
mod tests {
    use super::WindowButton::{Close, Maximize, Minimize};
    use super::*;

    #[test]
    fn the_desktop_orders_the_buttons() {
        // "close,minimize:maximize"
        let layout = ([Some(Close), Some(Minimize), None], [Some(Maximize), None, None]);
        assert_eq!(
            arrange(Some(layout), true, |_| true),
            Buttons { left: vec![Close, Minimize], right: vec![Maximize] }
        );
        // No order given: the usual three on the right.
        assert_eq!(
            arrange(None, true, |_| true),
            Buttons { left: vec![], right: vec![Minimize, Maximize, Close] }
        );
    }

    /// A tiling desktop has nowhere to minimise to; a dead button is worse
    /// than none.
    #[test]
    fn a_button_the_desktop_cannot_honour_is_not_drawn() {
        assert_eq!(arrange(None, true, |b| b == Close).right, vec![Close]);
    }

    /// GNOME's default, ":close", reaches XFCE and others unasked.
    #[test]
    fn only_gnome_leaves_a_working_button_out() {
        let right = ([None; 3], [Some(Close), None, None]);
        assert_eq!(arrange(Some(right), true, |_| true).right, vec![Close]);
        assert_eq!(
            arrange(Some(right), false, |_| true).right,
            vec![Minimize, Maximize, Close]
        );
        let left = ([Some(Close), None, None], [None; 3]);
        assert_eq!(
            arrange(Some(left), false, |_| true),
            Buttons { left: vec![Close, Minimize, Maximize], right: vec![] }
        );
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    #[test]
    fn either_switch_reduces_motion() {
        assert_eq!(either(None, None), None, "no answer is no answer");
        assert_eq!(either(Some(false), Some(true)), Some(true));
        assert_eq!(either(None, Some(false)), Some(false));
        assert_eq!(either(Some(true), None), Some(true));
    }
}
