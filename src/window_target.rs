use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use windows::{
    core::{factory, Error, Result},
    Foundation::{EventRegistrationToken, TypedEventHandler},
    Graphics::Capture::GraphicsCaptureItem,
    Win32::{
        Foundation::{E_INVALIDARG, HWND, POINT, RECT},
        Graphics::{Dwm::*, Gdi::ClientToScreen},
        System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop,
        UI::WindowsAndMessaging::*,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Bounds {
    fn from_rect(r: RECT) -> Option<Self> {
        let width = r.right.checked_sub(r.left)?;
        let height = r.bottom.checked_sub(r.top)?;
        (width > 0 && height > 0).then_some(Self {
            x: r.left,
            y: r.top,
            width: width as u32,
            height: height as u32,
        })
    }

    fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.width as i32
            && other.x < self.x + self.width as i32
            && self.y < other.y + other.height as i32
            && other.y < self.y + self.height as i32
    }

    pub fn size(self) -> (u32, u32) {
        (self.width, self.height)
    }

    // WGC surfaces may include the non-client border. Never guess a crop
    // during a DPI transition when the geometry snapshots disagree.
    pub fn offset(self, size: (u32, u32), edges: [Option<Self>; 2]) -> Option<(u32, u32)> {
        if self.size() == size {
            return Some((0, 0));
        }
        let mut found = None;
        for outer in edges.into_iter().flatten().filter(|r| r.size() == size) {
            let x = u32::try_from(self.x.checked_sub(outer.x)?).ok()?;
            let y = u32::try_from(self.y.checked_sub(outer.y)?).ok()?;
            if x.checked_add(self.width)? > size.0 || y.checked_add(self.height)? > size.1 {
                return None;
            }
            if found.is_some_and(|v| v != (x, y)) {
                return None;
            }
            found = Some((x, y));
        }
        found
    }
}

fn edges(hwnd: HWND) -> [Option<Bounds>; 2] {
    unsafe {
        let mut r = RECT::default();
        let extended = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as _,
            std::mem::size_of::<RECT>() as u32,
        )
        .ok()
        .and_then(|_| Bounds::from_rect(r));
        let window = GetWindowRect(hwnd, &mut r)
            .ok()
            .and_then(|_| Bounds::from_rect(r));
        [extended, window]
    }
}

fn cloaked(hwnd: HWND) -> bool {
    let mut flags = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut flags as *mut _ as _, 4);
    }
    flags != 0
}

pub struct Target {
    pub hwnd: HWND,
    pid: u32,
    pub exe: String,
    pub item: GraphicsCaptureItem,
    closed: Arc<AtomicBool>,
    token: EventRegistrationToken,
}

impl Target {
    pub fn select(hwnd: HWND) -> Result<Self> {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if hwnd.0.is_null()
                || pid == 0
                || pid == std::process::id()
                || !IsWindowVisible(hwnd).as_bool()
                || IsIconic(hwnd).as_bool()
                || hwnd == GetDesktopWindow()
                || hwnd == GetShellWindow()
                || GetAncestor(hwnd, GA_ROOT) != hwnd
                || cloaked(hwnd)
            {
                return Err(Error::new(
                    E_INVALIDARG,
                    "Select a visible application window",
                ));
            }
            let exe = crate::game_exe(hwnd)
                .ok_or_else(|| Error::new(E_INVALIDARG, "Unsupported application"))?;
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForWindow(hwnd)?;
            let closed = Arc::new(AtomicBool::new(false));
            let signal = closed.clone();
            let token = item.Closed(&TypedEventHandler::new(move |_, _| {
                signal.store(true, Ordering::Release);
                Ok(())
            }))?;
            Ok(Self {
                hwnd,
                pid,
                exe,
                item,
                closed,
                token,
            })
        }
    }

    pub fn alive(&self) -> bool {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(self.hwnd, Some(&mut pid));
        }
        pid == self.pid && !self.closed.load(Ordering::Acquire)
    }

    pub fn edges(&self) -> [Option<Bounds>; 2] {
        edges(self.hwnd)
    }

    pub fn client(&self) -> Option<Bounds> {
        unsafe {
            if GetForegroundWindow() != self.hwnd
                || !IsWindowVisible(self.hwnd).as_bool()
                || IsIconic(self.hwnd).as_bool()
                || cloaked(self.hwnd)
            {
                return None;
            }
            let mut r = RECT::default();
            GetClientRect(self.hwnd, &mut r).ok()?;
            let mut origin = POINT::default();
            ClientToScreen(self.hwnd, &mut origin).ok().ok()?;
            Some(Bounds {
                x: origin.x,
                y: origin.y,
                ..Bounds::from_rect(r)?
            })
        }
    }

    pub fn covered(&self, overlay: HWND, client: Bounds) -> bool {
        // Walk upwards only on the desktop z-order, skipping our own overlay.
        let mut prev = self.hwnd;
        for _ in 0..256 {
            unsafe {
                let Ok(h) = GetWindow(prev, GW_HWNDPREV) else {
                    return false;
                };
                prev = h;
                if h == overlay
                    || !IsWindowVisible(h).as_bool()
                    || IsIconic(h).as_bool()
                    || (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0) != 0
                {
                    continue;
                }
                let [extended, window] = edges(h);
                if extended.or(window).is_some_and(|r| r.overlaps(client)) && !cloaked(h) {
                    return true;
                }
            }
        }
        true
    }
}
impl Drop for Target {
    fn drop(&mut self) {
        let _ = self.item.RemoveClosed(self.token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CLIENT: Bounds = Bounds {
        x: -500,
        y: -200,
        width: 900,
        height: 580,
    };
    #[test]
    fn crop_crosses_both_axes_without_clamping_to_monitor() {
        let outer = Bounds {
            x: -508,
            y: -232,
            width: 916,
            height: 620,
        };
        assert_eq!(
            CLIENT.offset(outer.size(), [Some(outer), None]),
            Some((8, 32))
        );
        assert_eq!(CLIENT.offset(CLIENT.size(), [None, None]), Some((0, 0)));
    }
    #[test]
    fn reject_stale_or_ambiguous_bounds() {
        let r = Bounds {
            x: -510,
            y: -230,
            width: 920,
            height: 620,
        };
        assert_eq!(CLIENT.offset((800, 600), [Some(r), None]), None);
        assert_eq!(
            CLIENT.offset(r.size(), [Some(r), Some(Bounds { x: -511, ..r })]),
            None
        );
        assert_eq!(
            CLIENT.offset(r.size(), [Some(Bounds { x: -480, ..r }), None]),
            None
        );
    }
    #[test]
    fn adjacent_window_is_not_an_occluder() {
        assert!(!CLIENT.overlaps(Bounds { x: 400, ..CLIENT }));
        assert!(CLIENT.overlaps(Bounds { x: 399, ..CLIENT }));
    }
}
