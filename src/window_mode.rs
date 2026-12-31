use crate::{
    capture::{wgc::Window, Frame},
    window_target::{Bounds, Target},
    ProfileCfg,
};
use std::time::{Duration, Instant};
use windows::{
    core::Result,
    Win32::{
        Foundation::HWND,
        Graphics::Direct3D11::ID3D11Device,
        UI::{
            Shell::{Shell_NotifyIconW, NIF_TIP, NIM_MODIFY, NOTIFYICONDATAW},
            WindowsAndMessaging::*,
        },
    },
};

pub fn parse(args: &[String]) -> std::result::Result<bool, &'static str> {
    let mut window = false;
    for (idx, arg) in args.iter().enumerate() {
        if arg == "--capture" {
            match args.get(idx + 1).map(String::as_str) {
                Some("window") => window = true,
                Some("desktop") => window = false,
                _ => return Err("Use --capture window or --capture desktop"),
            }
        } else if arg.starts_with("--capture=") {
            return Err("Use --capture window or --capture desktop");
        }
    }
    Ok(window)
}

pub fn needs_restart(before: Option<Bounds>, after: Option<Bounds>) -> bool {
    before.map(Bounds::size) != after.map(Bounds::size)
}

pub fn settings(
    defaults: ProfileCfg,
    profile: Option<ProfileCfg>,
    forced: Option<i32>,
) -> ProfileCfg {
    let mut cfg = profile.unwrap_or(defaults);
    if let Some(mode) = forced {
        cfg.mode_idx = mode
    }
    cfg
}

pub fn tip(hwnd: HWND, text: &str) {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    let mut buf = [0u16; 128];
    for (dst, ch) in buf[..127]
        .iter_mut()
        .zip(format!("Ally FrameGen | {text}").encode_utf16())
    {
        *dst = ch;
    }
    data.szTip = buf;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

#[derive(Default)]
pub struct Selection {
    pub target: Option<Target>,
    pub delayed: Option<Instant>,
    pub bounds: Option<Bounds>,
    pub capture: Option<Window>,
    pub retry: Option<Instant>,
    checked: Option<Instant>,
    covered: bool,
}

impl Selection {
    pub fn change(&mut self, clear: bool) -> Result<()> {
        self.delayed = None;
        self.retry = None;
        self.checked = None;
        self.capture = None;
        self.bounds = None;
        let hwnd = unsafe { GetForegroundWindow() };
        let old = self.target.take();
        if !clear && !old.is_some_and(|t| t.hwnd == hwnd && t.alive()) {
            self.target = Some(Target::select(hwnd)?);
        }
        Ok(())
    }
    pub fn visible(&mut self, overlay: HWND, enabled: bool) -> Option<Bounds> {
        if !enabled || self.retry.is_some_and(|at| Instant::now() < at) {
            return None;
        }
        let target = self.target.as_ref()?;
        let client = target.client()?;
        if self.bounds != Some(client)
            || self
                .checked
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(12))
        {
            self.covered = target.covered(overlay, client);
            self.checked = Some(Instant::now());
        }
        (!self.covered).then_some(client)
    }
    pub fn frame(&mut self, device: &ID3D11Device, frequency: f64) -> Result<Option<Frame>> {
        let (Some(target), Some(bounds)) = (&self.target, self.bounds) else {
            return Ok(None);
        };
        if self.capture.is_none() {
            self.capture = Some(Window::open(device, target)?);
        }
        self.capture
            .as_mut()
            .unwrap()
            .next_frame(target, bounds, frequency)
    }
    pub fn can_present(&self, overlay: HWND) -> bool {
        self.target.as_ref().is_some_and(|t| {
            t.alive()
                && t.client()
                    .is_some_and(|r| self.bounds == Some(r) && !t.covered(overlay, r))
        })
    }
}

// Prefer the output covering the largest part of the window only when
// rebuilding a failed renderer. Moving a window never selects a new source.
pub fn adapter_for(hwnd: HWND) -> Option<windows::Win32::Graphics::Dxgi::IDXGIAdapter> {
    use windows::Win32::Graphics::{
        Dxgi::*,
        Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST},
    };
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for a in 0.. {
            let adapter = factory.EnumAdapters(a).ok()?;
            for i in 0.. {
                let Ok(output) = adapter.EnumOutputs(i) else {
                    break;
                };
                if output.GetDesc().is_ok_and(|d| d.Monitor == monitor) {
                    return Some(adapter);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn movement_preserves_session_but_pause_and_resize_invalidate_it() {
        let a = Bounds {
            x: -992,
            y: 131,
            width: 640,
            height: 360,
        };
        assert!(!needs_restart(Some(a), Some(Bounds { x: -320, ..a })));
        assert!(!needs_restart(Some(a), Some(Bounds { x: 220, ..a })));
        assert!(needs_restart(Some(a), Some(Bounds { width: 720, ..a })));
        assert!(needs_restart(Some(a), None));
        assert!(needs_restart(None, Some(a)));
    }
    #[test]
    fn default_is_desktop_and_invalid_capture_never_falls_back() {
        assert_eq!(parse(&[]), Ok(false));
        assert_eq!(parse(&["--capture".into(), "window".into()]), Ok(true));
        assert!(parse(&["--capture".into()]).is_err());
        assert!(parse(&["--capture".into(), "bad".into()]).is_err());
    }
    #[test]
    fn explicit_mode_wins_without_changing_profile_hud() {
        let global = ProfileCfg {
            mode_idx: 6,
            show_graph: true,
            show_fps: 1,
        };
        let game = ProfileCfg {
            mode_idx: 3,
            show_graph: false,
            show_fps: 0,
        };
        let out = settings(global, Some(game), Some(0));
        assert_eq!((out.mode_idx, out.show_graph, out.show_fps), (0, false, 0));
        assert_eq!(settings(global, None, None).mode_idx, 6);
    }
}
