#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod window_target;
mod window_mode;
mod ort_npu;

use ort_npu::{NpuFlowEngine, DUALPYR_MODEL_FILES, ENC_H, ENC_W, OUT_H, OUT_HW, OUT_PACK_LEN, OUT_W};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::{s, w, Interface, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT,
    POINT, WPARAM,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, CreateWaitableTimerExW, GetCurrentProcess, GetCurrentThread,
    OpenProcess, QueryFullProcessImageNameW, SetEvent, SetPriorityClass, SetThreadPriority,
    SetWaitableTimer, WaitForMultipleObjects, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, HIGH_PRIORITY_CLASS, INFINITE, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwareness, PROCESS_PER_MONITOR_DPI_AWARE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::Input::XboxController::{
    XInputGetState, XInputSetState, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
    XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
    XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START, XINPUT_STATE,
    XINPUT_VIBRATION,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_RELEASES_URL: &str = "https://github.com/sdil87/ally-fg/releases";

const WM_TRAYICON: u32 = WM_APP + 1;
const IDM_TRAY_VERSION: usize = 100;
const IDM_TRAY_TOGGLE: usize = 101;
const IDM_TRAY_MENU: usize = 102;
const IDM_TRAY_QUIT: usize = 103;
const IDM_TRAY_BOOT: usize = 104;
const IDM_TRAY_GITHUB: usize = 105;

static WINDOW_MODE: AtomicBool = AtomicBool::new(false);
static AUTOSTART_STATE: AtomicBool = AtomicBool::new(false);
static PENDING_ACTION: AtomicU32 = AtomicU32::new(0);

const HLSL_SRC: &str = include_str!("shaders_dualpyr.hlsl");

fn to_wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn parse_app_version(s: &str) -> [i32; 4] {
    let core = s.split('-').next().unwrap_or(s);
    let mut parts = core.split('.');
    let maj = parts.next().and_then(|p| p.parse::<i32>().ok()).unwrap_or(0).clamp(0, 99);
    let min = parts.next().and_then(|p| p.parse::<i32>().ok()).unwrap_or(0).clamp(0, 99);
    let pat = parts.next().and_then(|p| p.parse::<i32>().ok()).unwrap_or(0).clamp(0, 99);
    [maj, min, pat, 0]
}

fn open_github_releases() {
    let url = to_wide_str(GITHUB_RELEASES_URL);
    unsafe {
        let _ = ShellExecuteW(
            HWND(std::ptr::null_mut()),
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[repr(C)]
struct ParamsCB {
    res: [f32; 2],
    mode: i32,
    show_fps: i32,
    real_fps: i32,
    out_fps: i32,
    alpha: f32,
    mode_idx: i32,
    split_mode: i32,
    menu_open: i32,
    menu_sel: i32,
    flags: i32,
    ver: [i32; 4],
    graph: [f32; 64],
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            SetCursor(None);
            LRESULT(1)
        }
        WM_TRAYICON => {
            let ev = (lparam.0 as u32) & 0xFFFF;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                PENDING_ACTION.store(1, Ordering::Relaxed);
            } else if ev == WM_RBUTTONUP {
                if let Ok(hmenu) = CreatePopupMenu() {
                    let ver_hdr = to_wide_str(&format!("Ally FrameGen v{APP_VERSION}"));
                    let _ = AppendMenuW(hmenu, MF_STRING | MF_GRAYED, IDM_TRAY_VERSION, PCWSTR(ver_hdr.as_ptr()));
                    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                    let _ = AppendMenuW(hmenu, MF_STRING, IDM_TRAY_TOGGLE, w!("Toggle FG (Alt+PgUp / View+R3)"));
                    let _ = AppendMenuW(hmenu, MF_STRING, IDM_TRAY_MENU, w!("Open Menu (Alt+PgDn / View+Menu)"));
                    if WINDOW_MODE.load(Ordering::Relaxed) {
                        let _ = AppendMenuW(hmenu, MF_STRING, 106, w!("Select foreground window in 3s (Ctrl+Alt+W)"));
                        let _ = AppendMenuW(hmenu, MF_STRING, 107, w!("Clear window selection"));
                    }
                    let boot_flags = MF_STRING | if AUTOSTART_STATE.load(Ordering::Relaxed) { MF_CHECKED } else { MF_UNCHECKED };
                    let _ = AppendMenuW(hmenu, boot_flags, IDM_TRAY_BOOT, w!("Start at Windows Boot"));
                    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                    let _ = AppendMenuW(hmenu, MF_STRING, IDM_TRAY_GITHUB, w!("Check for Updates (GitHub)..."));
                    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
                    let _ = AppendMenuW(hmenu, MF_STRING, IDM_TRAY_QUIT, w!("Quit Ally FrameGen"));
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetForegroundWindow(hwnd);
                    let _ = TrackPopupMenu(hmenu, TPM_BOTTOMALIGN | TPM_LEFTALIGN, pt.x, pt.y, 0, hwnd, None);
                    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
                    let _ = DestroyMenu(hmenu);
                }
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            let id = wparam.0 as u32;
            let action = match id {
                1..=6 => id,
                11 => 1,
                16 => 6,
                17 => 9,
                _ => 0,
            };
            if action != 0 {
                PENDING_ACTION.store(action, Ordering::Relaxed);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match (wparam.0 & 0xFFFF) as usize {
                106 => PENDING_ACTION.store(10, Ordering::Relaxed),
                107 => PENDING_ACTION.store(11, Ordering::Relaxed),
                IDM_TRAY_TOGGLE => PENDING_ACTION.store(1, Ordering::Relaxed),
                IDM_TRAY_MENU => PENDING_ACTION.store(6, Ordering::Relaxed),
                IDM_TRAY_BOOT => PENDING_ACTION.store(7, Ordering::Relaxed),
                IDM_TRAY_GITHUB => PENDING_ACTION.store(8, Ordering::Relaxed),
                IDM_TRAY_QUIT => PENDING_ACTION.store(4, Ordering::Relaxed),
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn load_app_icon() -> HICON {
    unsafe {
        if let Ok(hinst) = GetModuleHandleW(None) {
            if let Ok(ic) = LoadIconW(hinst, PCWSTR(1 as *const u16)) {
                return ic;
            }
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = load_app_icon();
        let tip: Vec<u16> = format!("Ally FrameGen v{APP_VERSION} (XDNA 2) - Alt+PgUp / Alt+PgDn").encode_utf16().collect();
        let n = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn find_ort_dll(base_dir: &Path) -> String {
    let candidates = [
        base_dir.join("onnxruntime.dll"),
        base_dir.join(r".venv\Lib\site-packages\onnxruntime\capi\onnxruntime.dll"),
    ];
    for c in &candidates {
        if c.exists() {
            return c.to_string_lossy().into_owned();
        }
    }
    "onnxruntime.dll".to_string()
}

fn is_vitis_ep_pkg_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("winml.amd.npu") || lower.contains("vitisai")
}

fn find_vitis_dll_in_dir(dir: &Path) -> Option<PathBuf> {
    let candidates = [
        dir.join(r"ExecutionProvider\onnxruntime_vitisai_ep.dll"),
        dir.join("onnxruntime_vitisai_ep.dll"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

fn query_appx_vitis_ep(all_users: bool) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let cmd = if all_users {
        "Get-AppxPackage -AllUsers | Where-Object { $_.Name -like '*WinML.AMD.NPU*' -or $_.Name -like '*VitisAI*' } | Sort-Object { [version]$_.Version } -Descending | ForEach-Object { $_.InstallLocation }"
    } else {
        "Get-AppxPackage | Where-Object { $_.Name -like '*WinML.AMD.NPU*' -or $_.Name -like '*VitisAI*' } | Sort-Object { [version]$_.Version } -Descending | ForEach-Object { $_.InstallLocation }"
    };
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", cmd])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let loc = line.trim();
        if loc.is_empty() { continue; }
        if let Some(dll) = find_vitis_dll_in_dir(Path::new(loc)) {
            return Some(dll.to_string_lossy().into_owned());
        }
    }
    None
}

fn find_vitis_ep_dll(base_dir: &Path) -> String {
    if let Ok(env_path) = std::env::var("ALLY_FG_VITIS_EP") {
        let p = PathBuf::from(env_path.trim());
        if p.exists() {
            return p.to_string_lossy().into_owned();
        }
    }
    if let Some(local) = find_vitis_dll_in_dir(base_dir) {
        return local.to_string_lossy().into_owned();
    }
    if let Some(dll) = query_appx_vitis_ep(false) {
        return dll;
    }
    if let Ok(entries) = std::fs::read_dir(r"C:\Program Files\WindowsApps") {
        let mut matches: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).map(is_vitis_ep_pkg_name).unwrap_or(false))
            .collect();
        matches.sort_by(|a, b| {
            let sa = a.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let sb = b.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let pa = sa.to_ascii_lowercase().contains("winml.amd.npu");
            let pb = sb.to_ascii_lowercase().contains("winml.amd.npu");
            pa.cmp(&pb).then_with(|| sa.cmp(sb))
        });
        for dir in matches.into_iter().rev() {
            if let Some(dll) = find_vitis_dll_in_dir(&dir) {
                return dll.to_string_lossy().into_owned();
            }
        }
    }
    if let Some(dll) = query_appx_vitis_ep(true) {
        return dll;
    }
    r"C:\Program Files\WindowsApps\Microsoft.WinML.AMD.NPU.EP.Framework.2_2.1000.81.0_x64__8wekyb3d8bbwe\ExecutionProvider\onnxruntime_vitisai_ep.dll".to_string()
}

fn compile_shader(entry: PCSTR, target: PCSTR) -> Vec<u8> {
    unsafe {
        let mut blob = None;
        let mut err = None;
        let hr = D3DCompile(
            HLSL_SRC.as_ptr() as *const c_void,
            HLSL_SRC.len(),
            None,
            None,
            None,
            entry,
            target,
            1u32 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &mut blob,
            Some(&mut err),
        );
        if hr.is_err() {
            if let Some(e) = err {
                let s = std::slice::from_raw_parts(e.GetBufferPointer() as *const u8, e.GetBufferSize());
                panic!("HLSL compile error ({:?}): {}", entry.to_string(), String::from_utf8_lossy(s));
            }
            panic!("HLSL compile failed ({:?}): {:?}", entry.to_string(), hr);
        }
        let b = blob.unwrap();
        std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec()
    }
}

fn create_overlay_hwnd(w: i32, h: i32, hidden: bool) -> HWND {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let cls = w!("Ally_FG_DX11_CLS");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hIcon: load_app_icon(),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let title = to_wide_str(&format!("Ally FrameGen v{APP_VERSION} (XDNA 2)"));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            cls,
            PCWSTR(title.as_ptr()),
            if hidden { WS_POPUP } else { WS_POPUP | WS_VISIBLE },
            0, 0, w, h,
            None, None, hinst, None,
        ).expect("CreateWindowExW failed");
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        if !hidden { let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW); }
        hwnd
    }
}

struct NpuResult {
    gen: u64,
    pair_a: u64,
    pair_b: u64,
    ready: bool,
    scene_cut: bool,
    is_static: bool,
    mean_diff: f32,
    bgra_recycled: Vec<u8>,
    out_pack: Vec<u16>,
    npu_ms: f64,
    npu_only_ms: f64,
    cpu_glue_ms: f64,
    done_at: Instant,
    error: Option<String>,
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_TASK: &str = "AllyFrameGen_AutoStart";
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn cfg_path() -> PathBuf { app_dir().join("ally_fg.cfg") }

fn is_autostart_enabled() -> bool {
    use std::os::windows::process::CommandExt;
    let task_ok = std::process::Command::new("schtasks.exe")
        .args(["/Query", "/TN", AUTOSTART_TASK])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if task_ok { return true; }
    std::process::Command::new("reg.exe")
        .args(["query", RUN_KEY, "/v", "Ally_FG"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn set_autostart(enable: bool) -> bool {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("reg.exe").args(["delete", RUN_KEY, "/v", "Ally_FG", "/f"]).creation_flags(CREATE_NO_WINDOW).output();
    let _ = std::process::Command::new("reg.exe").args(["delete", RUN_KEY, "/v", "NPU_FG", "/f"]).creation_flags(CREATE_NO_WINDOW).output();
    let _ = std::fs::remove_file(app_dir().join("run_autostart.vbs"));
    if enable {
        let exe = std::env::current_exe().unwrap_or_else(|_| app_dir().join("ally_fg.exe"));
        let capture = if WINDOW_MODE.load(Ordering::Relaxed) { " --capture window" } else { "" };
        let tr = format!("\"{}\" --start-hidden{capture}", exe.to_string_lossy());
        let _ = std::process::Command::new("schtasks.exe")
            .args(["/Create", "/TN", AUTOSTART_TASK, "/TR", &tr, "/SC", "ONLOGON", "/RL", "LIMITED", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    } else {
        let _ = std::process::Command::new("schtasks.exe")
            .args(["/Delete", "/TN", AUTOSTART_TASK, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    is_autostart_enabled()
}

#[derive(Clone, Copy, Debug)]
struct ProfileCfg {
    mode_idx: i32,
    show_graph: bool,
    show_fps: i32,
}

fn profiles_path() -> PathBuf { app_dir().join("ally_fg_profiles.ini") }

fn parse_profiles_str(txt: &str) -> BTreeMap<String, ProfileCfg> {
    let mut map = BTreeMap::new();
    let mut cur_key: Option<String> = None;
    let mut cur_cfg = ProfileCfg { mode_idx: 0, show_graph: true, show_fps: 1 };
    for raw in txt.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') { continue; }
        if line.starts_with('[') && line.ends_with(']') && line.len() > 2 {
            if let Some(k) = cur_key.take() { map.insert(k, cur_cfg); }
            cur_key = Some(line[1..line.len() - 1].trim().to_ascii_lowercase());
            cur_cfg = ProfileCfg { mode_idx: 0, show_graph: true, show_fps: 1 };
        } else if let Some((k, v)) = line.split_once('=') {
            let n = v.trim().parse::<i32>().unwrap_or(0);
            match k.trim() {
                "mode_idx" => cur_cfg.mode_idx = n.clamp(0, 6),
                "show_graph" => cur_cfg.show_graph = n != 0,
                "show_fps" => cur_cfg.show_fps = if n != 0 { 1 } else { 0 },
                _ => {}
            }
        }
    }
    if let Some(k) = cur_key { map.insert(k, cur_cfg); }
    map
}

fn load_profiles() -> BTreeMap<String, ProfileCfg> {
    let Ok(txt) = std::fs::read_to_string(profiles_path()) else { return BTreeMap::new(); };
    parse_profiles_str(&txt)
}

fn save_profiles(profiles: &BTreeMap<String, ProfileCfg>) {
    let mut out = String::from("# Ally FrameGen Per-Game Auto-Profiles (managed automatically)\n");
    for (exe, cfg) in profiles {
        out.push_str(&format!(
            "\n[{exe}]\nmode_idx={}\nshow_graph={}\nshow_fps={}\n",
            cfg.mode_idx,
            if cfg.show_graph { 1 } else { 0 },
            cfg.show_fps,
        ));
    }
    let _ = std::fs::write(profiles_path(), out);
}

fn game_exe(fg: HWND) -> Option<String> {
    unsafe {
        if fg.0.is_null() { return None; }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 { return None; }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 { return None; }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let exe = Path::new(&full).file_name()?.to_string_lossy().to_ascii_lowercase();
        const IGNORED: &[&str] = &[
            "ally_fg.exe", "npu_fg.exe", "explorer.exe", "searchhost.exe",
            "shellexperiencehost.exe", "startmenuexperiencehost.exe", "applicationframehost.exe",
            "textinputhost.exe", "taskmgr.exe", "lockapp.exe", "dwm.exe",
            "armourycrate.exe", "armourycrate.usersessionhelper.exe",
            "armourycratese.usersessionhelper.exe", "gamingservicesui.exe", "pickerhost.exe", "acse.exe",
        ];
        if IGNORED.contains(&exe.as_str()) { return None; }
        Some(exe)
    }
}

fn save_cfg(mode_idx: i32, show_graph: bool, show_fps: i32) {
    let txt = format!(
        "mode_idx={mode_idx}\nshow_graph={}\nshow_fps={show_fps}\n",
        if show_graph { 1 } else { 0 },
    );
    let _ = std::fs::write(cfg_path(), txt);
}

fn load_cfg(mode_idx: &mut i32, show_graph: &mut bool, show_fps: &mut i32) {
    if let Ok(txt) = std::fs::read_to_string(cfg_path()) {
        for line in txt.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let n = v.trim().parse::<i32>().unwrap_or(0);
                match k.trim() {
                    "mode_idx" => *mode_idx = n.clamp(0, 6),
                    "show_graph" => *show_graph = n != 0,
                    "show_fps" => *show_fps = if n != 0 { 1 } else { 0 },
                    _ => {}
                }
            }
        }
    }
}

/// Leaky-bucket hysteresis filter for desktop/pause 30 Hz idle throttling:
/// Invisible Windows 11 DWM/MPO taskbar tint flickers (1–3 frames of ~0.0027 SAD followed by
/// dozens of 0.0000 static frames) never push `score` to 8, keeping idle 30/30 rock-solid.
/// Real game/video motion (>= 0.015 SAD jumps to 8 on frame 1; sustained micro-motion adds +2
/// vs -1 per static frame) wakes full-speed FG immediately and stays awake even at 50% duty cycle.
fn update_idle_motion_score(score: &mut u8, is_static: bool, mean_diff: f32) -> bool {
    if is_static {
        *score = score.saturating_sub(1);
    } else if mean_diff >= 0.015 {
        *score = 8;
    } else {
        *score = (*score + 2).min(8);
    }
    *score == 0
}

fn show_msg_box(title: &str, msg: &str, is_error: bool) {
    let mut t: Vec<u16> = title.encode_utf16().collect();
    t.push(0);
    let mut m: Vec<u16> = msg.encode_utf16().collect();
    m.push(0);
    let flags = MB_OK | if is_error { MB_ICONERROR } else { MB_ICONINFORMATION };
    unsafe {
        let _ = MessageBoxW(HWND(std::ptr::null_mut()), PCWSTR(m.as_ptr()), PCWSTR(t.as_ptr()), flags);
    }
}

/// Offline bit-exact parity & speed verification mode (`--verify-dualpyr <in_f32.bin> <out_f32.bin>`).
fn run_verify_dualpyr(in_path: &str, out_path: &str, log_path: &str) {
    let mut log_f = if !log_path.is_empty() { std::fs::File::create(log_path).ok() } else { None };
    let mut logln = |s: String| {
        eprintln!("{s}");
        if let Some(ref mut f) = log_f {
            let _ = writeln!(f, "{s}");
        }
    };

    let base_dir = app_dir();
    let ort_dll = find_ort_dll(&base_dir);
    let vitis_dll = find_vitis_ep_dll(&base_dir);
    let t_init = Instant::now();
    let mut npu = match NpuFlowEngine::new(&ort_dll, &vitis_dll, &base_dir, 0, false) {
        Ok(e) => e,
        Err(err) => {
            logln(format!("[VERIFY] NPU init FAILED: {err}"));
            std::process::exit(1);
        }
    };
    logln(format!("[VERIFY] DualPyr v4-Fast NPU init OK in {:.2}s", t_init.elapsed().as_secs_f64()));

    let raw = std::fs::read(in_path).expect("Failed to read verify input binary");
    let frame_floats = 3 * ENC_H * ENC_W;
    let frame_bytes = frame_floats * 4;
    assert!(raw.len() % frame_bytes == 0 && raw.len() >= frame_bytes * 2, "Invalid frame binary size");
    let n_frames = raw.len() / frame_bytes;
    let floats: Vec<f32> = raw
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();

    let mut out_bytes = Vec::with_capacity((n_frames - 1) * OUT_PACK_LEN * 4);
    let mut totals = Vec::new();
    let mut npus = Vec::new();
    let mut cpus = Vec::new();

    for i in 0..n_frames {
        let frame = &floats[i * frame_floats..(i + 1) * frame_floats];
        let t0 = Instant::now();
        let ready = npu.process_raw_planar(1, (i + 1) as u64, frame).expect("NPU process_raw_planar failed");
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if ready {
            totals.push(ms);
            npus.push(npu.last_npu_only_ms);
            cpus.push(npu.last_cpu_glue_ms);
            for &v in &npu.out_pack {
                out_bytes.extend_from_slice(&v.to_le_bytes());
            }
            if i <= 3 || i + 1 == n_frames {
                logln(format!(
                    "[VERIFY] pair {:02}: total={:.2}ms (npu={:.2}ms + cpu={:.2}ms)",
                    i - 1, ms, npu.last_npu_only_ms, npu.last_cpu_glue_ms
                ));
            }
        }
    }
    std::fs::write(out_path, &out_bytes).expect("Failed to write verify output binary");
    if totals.len() >= 3 {
        let mut t_s = totals[2..].to_vec();
        let mut n_s = npus[2..].to_vec();
        let mut c_s = cpus[2..].to_vec();
        t_s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        n_s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        c_s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mid = t_s.len() / 2;
        logln(format!(
            "[VERIFY] DONE {} pairs | steady p50 total={:.2}ms (npu={:.2}ms + cpu={:.2}ms) | min={:.2}ms",
            totals.len(), t_s[mid], n_s[mid], c_s[mid], t_s[0]
        ));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let window_mode = match window_mode::parse(&args) {
        Ok(mode) => mode,
        Err(e) => { show_msg_box("Ally FrameGen", e, true); return; }
    };
    WINDOW_MODE.store(window_mode, Ordering::Relaxed);
    let mut duration_s: f64 = 0.0;
    let mut show_fps: i32 = 1;
    let mut mode_idx: i32 = 0; // 0=2X, 1=3X, 2=A72, 3=A90, 4=A120, 5=4X, 6=A60
    let mut show_graph: bool = true;
    let autostart_on: bool = is_autostart_enabled();
    AUTOSTART_STATE.store(autostart_on, Ordering::Relaxed);
    let mut start_hidden: bool = false;
    let mut stats_out = String::new();
    let mut ready_file = String::new();
    let mut log_path = String::new();
    let mut dump_prefix = String::new();
    let mut pipeline_mode: u8 = 2;
    let mut use_two_slots: bool = true;
    let mut mode_override: Option<i32> = None;
    let mut verify_args: Option<(String, String)> = None;

    load_cfg(&mut mode_idx, &mut show_graph, &mut show_fps);

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--verify-dualpyr" if i + 2 < args.len() => {
                verify_args = Some((args[i + 1].clone(), args[i + 2].clone()));
                i += 2;
            }
            "--log" if i + 1 < args.len() => { log_path = args[i + 1].clone(); i += 1; }
            "--duration" if i + 1 < args.len() => { duration_s = args[i + 1].parse().unwrap_or(0.0); i += 1; }
            "--mult" if i + 1 < args.len() => {
                let m = args[i + 1].parse::<i32>().unwrap_or(2);
                mode_idx = if m == 3 { 1 } else { 0 };
                if window_mode { mode_override = Some(mode_idx); }
                i += 1;
            }
            "--pipeline" if i + 1 < args.len() => {
                pipeline_mode = match args[i + 1].as_str() {
                    "baseline" | "0" => 0,
                    "a" | "1" => 1,
                    _ => 2,
                };
                i += 1;
            }
            "--slots" if i + 1 < args.len() => { use_two_slots = args[i + 1].as_str() != "1"; i += 1; }
            "--mode" if i + 1 < args.len() => {
                let m = args[i + 1].parse::<i32>().unwrap_or(mode_idx).clamp(0, 6);
                mode_idx = m;
                mode_override = Some(m);
                i += 1;
            }
            "--start-hidden" => { start_hidden = true; }
            "--no-badge" | "--no-fps" => { show_fps = 0; }
            "--stats" if i + 1 < args.len() => { stats_out = args[i + 1].clone(); i += 1; }
            "--ready" if i + 1 < args.len() => { ready_file = args[i + 1].clone(); i += 1; }
            "--dump-frame" if i + 1 < args.len() => { dump_prefix = args[i + 1].clone(); i += 1; }
            _ => {}
        }
        i += 1;
    }

    if let Some((in_p, out_p)) = verify_args {
        run_verify_dualpyr(&in_p, &out_p, &log_path);
        return;
    }

    let mut log_file = if !log_path.is_empty() { std::fs::File::create(&log_path).ok() } else { None };
    macro_rules! logln {
        ($($arg:tt)*) => {{
            let s = format!($($arg)*);
            eprintln!("{s}");
            if let Some(ref mut f) = log_file {
                let _ = writeln!(f, "{s}");
                let _ = f.flush();
            }
        }};
    }

    let _single_instance_mutex = unsafe {
        let h = CreateMutexW(None, false, w!("Local\\AllyFG_SingleInstance_v1")).ok();
        if GetLastError() == ERROR_ALREADY_EXISTS {
            show_msg_box(
                "Ally FrameGen",
                "Ally FrameGen is already running in the system tray.\n\nPress Alt+PageUp (or View+R3) to toggle FrameGen, or Alt+PageDown (View+Menu) to open the menu.",
                false,
            );
            if let Some(mh) = h { let _ = CloseHandle(mh); }
            return;
        }
        h
    };

    unsafe {
        let _ = SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE);
        let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        timeBeginPeriod(1);
    }

    let _apartment = if window_mode {
        match capture::wgc::Apartment::init() {
            Ok(guard) => Some(guard),
            Err(e) => { show_msg_box("Windows Graphics Capture", &e.to_string(), true); return; }
        }
    } else { None };
    let mut selection = window_mode::Selection::default();
    let global_cfg = ProfileCfg { mode_idx, show_graph, show_fps };

    // 1. Pre-flight check for ORT DLL + all 3 DualPyr v4-Fast EPContext models + WinML AMD NPU EP
    let base_dir = app_dir();
    let ort_dll = find_ort_dll(&base_dir);
    let vitis_dll = find_vitis_ep_dll(&base_dir);
    let mut missing_files = Vec::new();
    if !Path::new(&ort_dll).exists() { missing_files.push("onnxruntime.dll"); }
    for &mf in &DUALPYR_MODEL_FILES {
        if !base_dir.join(mf).exists() { missing_files.push(mf); }
    }
    if !missing_files.is_empty() {
        let list = missing_files.join("\n  • ");
        show_msg_box(
            "Ally FrameGen DualPyr — Missing Files",
            &format!(
                "Required runtime/model files were not found next to ally_fg.exe:\n\n  • {list}\n\nKeep onnxruntime.dll and all 3 v4_*_ctx.onnx files in the same folder."
            ),
            true,
        );
        return;
    }
    if !Path::new(&vitis_dll).exists() {
        show_msg_box(
            "Ally FrameGen — AMD XDNA 2 NPU Not Found",
            "A compatible AMD XDNA 2 NPU runtime was not found on this PC.\n\nPlease verify AMD NPU driver and Windows ML AMD NPU Execution Provider installation.",
            true,
        );
        return;
    }
    logln!("[NPU] Auto-discovered VitisAI EP: {vitis_dll}");

    let (tx_in, rx_in) = mpsc::sync_channel::<(u64, u64, Vec<u8>, Vec<u16>)>(1);
    let (tx_out, rx_out) = mpsc::sync_channel::<NpuResult>(1);
    let (tx_init, rx_init) = mpsc::sync_channel::<Result<f64, String>>(1);
    let npu_event = unsafe { CreateEventW(None, false, false, None).ok() };
    let npu_event_raw: isize = npu_event.map(|h| h.0 as isize).unwrap_or(0);

    let model_dir_worker = base_dir.clone();
    let npu_thread = std::thread::spawn(move || {
        // Keep NPU worker at normal priority so CPU glue never preempts the game's render threads!
        let t_init = Instant::now();
        let mut npu = match NpuFlowEngine::new(&ort_dll, &vitis_dll, &model_dir_worker, 0, false) {
            Ok(e) => {
                let _ = tx_init.send(Ok(t_init.elapsed().as_secs_f64()));
                e
            }
            Err(err) => {
                let _ = tx_init.send(Err(err));
                return;
            }
        };
        while let Ok((gen, frame_id, bgra, mut pack_buf)) = rx_in.recv() {
            let t0 = Instant::now();
            let (ready, err_opt) = match npu.process_frame(gen, frame_id, &bgra, ENC_W * 4) {
                Ok(r) => (r, None),
                Err(e) => (false, Some(e)),
            };
            let done_at = Instant::now();
            let npu_ms = done_at.duration_since(t0).as_secs_f64() * 1000.0;
            if ready && !npu.last_is_static {
                if pack_buf.len() != OUT_PACK_LEN {
                    pack_buf.resize(OUT_PACK_LEN, 0);
                }
                pack_buf.copy_from_slice(&npu.out_pack_f16);
            }
            let msg = NpuResult {
                gen,
                pair_a: npu.last_pair_a,
                pair_b: npu.last_pair_b,
                ready,
                scene_cut: npu.last_scene_cut,
                is_static: npu.last_is_static,
                mean_diff: npu.last_mean_diff,
                bgra_recycled: bgra,
                out_pack: pack_buf,
                npu_ms,
                npu_only_ms: npu.last_npu_only_ms,
                cpu_glue_ms: npu.last_cpu_glue_ms,
                done_at,
                error: err_opt,
            };
            if tx_out.send(msg).is_err() { break; }
            if npu_event_raw != 0 {
                unsafe { let _ = SetEvent(HANDLE(npu_event_raw as *mut c_void)); }
            }
        }
    });

    match rx_init.recv() {
        Ok(Ok(init_s)) => {
            logln!("[NPU] AllyFG-DualPyr v4-Fast (3 EPContext=1 calls, 384x256 -> 192x128 PixelShuffle + 1-pass 4-tap) ready in {init_s:.2}s!");
        }
        Ok(Err(err)) => {
            logln!("[Ally FrameGen] Startup error: {err}");
            show_msg_box("Ally FrameGen DualPyr — Startup Error", &format!("Failed to initialize AMD XDNA 2 NPU engine:\n\n{err}"), true);
            return;
        }
        Err(err) => {
            logln!("[Ally FrameGen] NPU worker channel closed: {err}");
            show_msg_box("Ally FrameGen DualPyr — Startup Error", &format!("NPU worker thread exited unexpectedly: {err}"), true);
            return;
        }
    }

    let options = RenderOptions {
        window_mode, global_cfg, mode_override, duration_s, ready_file, stats_out,
        dump_prefix, pipeline_mode, use_two_slots,
    };
    let worker = Worker { tx_in, rx_out, npu_event };
    let mut state = RenderState { cfg: global_cfg, active: !start_hidden, generation: 1, pending: false };
    for attempt in 0..=2 {
        let preferred = if attempt == 1 {
            selection.target.as_ref().and_then(|t| window_mode::adapter_for(t.hwnd))
        } else { None };
        match render(&options, &mut state, &mut selection, &worker, preferred, &mut log_file) {
            Ok(()) => break,
            Err(e) => {
                logln!("[DX11] Renderer stopped: {e} (attempt {})", attempt+1);
                selection.capture = None;
                selection.bounds = None;
                if !window_mode || attempt == 2 {
                    show_msg_box("Ally FrameGen", &format!("Graphics device unavailable. Restart Ally FrameGen after checking your displays.\n{e}"), true);
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
    drop(selection);
    drop(worker);
    let _ = npu_thread.join();
    unsafe {
        if let Some(ev) = npu_event { let _ = CloseHandle(ev); }
        timeEndPeriod(1);
    }
}

struct RenderOptions {
    window_mode: bool,
    global_cfg: ProfileCfg,
    mode_override: Option<i32>,
    duration_s: f64,
    ready_file: String,
    stats_out: String,
    dump_prefix: String,
    pipeline_mode: u8,
    use_two_slots: bool,
}

struct RenderState {
    cfg: ProfileCfg,
    active: bool,
    generation: u64,
    pending: bool,
}

struct Worker {
    tx_in: mpsc::SyncSender<(u64, u64, Vec<u8>, Vec<u16>)>,
    rx_out: mpsc::Receiver<NpuResult>,
    npu_event: Option<HANDLE>,
}

struct Overlay {
    hwnd: HWND,
    timer: Option<HANDLE>,
    registered: Vec<i32>,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            for &id in &self.registered { let _ = UnregisterHotKey(self.hwnd, id); }
            if let Some(h) = self.timer { let _ = CloseHandle(h); }
            remove_tray_icon(self.hwnd);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn render(
    options: &RenderOptions,
    state: &mut RenderState,
    selection: &mut window_mode::Selection,
    worker: &Worker,
    preferred: Option<IDXGIAdapter>,
    log_file: &mut Option<std::fs::File>,
) -> windows::core::Result<()> {
    let RenderOptions { window_mode, global_cfg, mode_override, duration_s, ref ready_file,
        ref stats_out, ref dump_prefix, pipeline_mode, use_two_slots } = *options;
    let Worker { ref tx_in, ref rx_out, npu_event } = *worker;
    let ProfileCfg { mut mode_idx, mut show_graph, mut show_fps } = state.cfg;
    let start_hidden = !state.active;
    let mut autostart_on = AUTOSTART_STATE.load(Ordering::Relaxed);
    macro_rules! logln {
        ($($arg:tt)*) => {{
            let line = format!($($arg)*);
            eprintln!("{line}");
            if let Some(f) = log_file.as_mut() {
                let _ = writeln!(f, "{line}");
                let _ = f.flush();
            }
        }};
    }
    // 2. Create D3D11 Device + DXGI Desktop Duplication
    let (device, ctx, mut desktop, mut width, mut height) = unsafe {
        let mut dev = None;
        let mut ctx = None;
        let fl = [D3D_FEATURE_LEVEL_11_0];
        D3D11CreateDevice(
            preferred.as_ref(),
            if preferred.is_some() { windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN }
            else { D3D_DRIVER_TYPE_HARDWARE }, None,
            if window_mode { D3D11_CREATE_DEVICE_BGRA_SUPPORT } else { D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED },
            Some(&fl), D3D11_SDK_VERSION,
            Some(&mut dev), None, Some(&mut ctx),
        )?;
        let dev = dev.unwrap();
        let ctx = ctx.unwrap();
        let dxgi_dev: IDXGIDevice = dev.cast().unwrap();
        let _ = dxgi_dev.SetGPUThreadPriority(0);
        if let Ok(dxgi_dev1) = dev.cast::<IDXGIDevice1>() {
            let _ = dxgi_dev1.SetMaximumFrameLatency(1);
        }
        if window_mode {
            (dev, ctx, None, 16, 16)
        } else {
            let desktop = capture::Desktop::open(&dev)?;
            let (w, h) = desktop.size;
            logln!("[DX11] Desktop Duplication ready: {w}x{h}");
            (dev, ctx, Some(desktop), w, h)
        }
    };

    let hwnd = create_overlay_hwnd(width as i32, height as i32, window_mode);
    let mut overlay = Overlay { hwnd, timer: None, registered: Vec::new() };
    add_tray_icon(hwnd);
    let (swap_chain, mut rtv_back, sc_flags, present_flags) = unsafe {
        let dxgi_dev: IDXGIDevice = device.cast().unwrap();
        let adapter: IDXGIAdapter = dxgi_dev.GetAdapter().unwrap();
        let factory: IDXGIFactory2 = adapter.GetParent().unwrap();

        let allow_tearing = factory.cast::<IDXGIFactory5>().ok().map(|f5| {
            let mut supported: u32 = 0;
            let hr = f5.CheckFeatureSupport(
                DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                &mut supported as *mut u32 as *mut c_void,
                std::mem::size_of::<u32>() as u32,
            );
            hr.is_ok() && supported != 0
        }).unwrap_or(false);

        let sc_flags = if allow_tearing { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32 } else { 0 };
        let p_flags = if allow_tearing { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) };

        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 3,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: sc_flags,
            ..Default::default()
        };
        let sc = factory.CreateSwapChainForHwnd(&device, hwnd, &sc_desc, None, None)?;
        let bb: ID3D11Texture2D = sc.GetBuffer(0)?;
        let mut rtv = None;
        device.CreateRenderTargetView(&bb, None, Some(&mut rtv))?;
        logln!("[DX11] SwapChain ready (BufferCount=3, VRR/ALLOW_TEARING={allow_tearing})");
        (sc, rtv.unwrap(), sc_flags, p_flags)
    };

    // 4. Compile ONLY 5 ultra-lean DualPyr D3D11 Shaders!
    let t_sh = Instant::now();
    let mk_ps = |entry: PCSTR| -> windows::core::Result<ID3D11PixelShader> {
        let b = compile_shader(entry, s!("ps_5_0"));
        unsafe {
            let mut ps = None;
            device.CreatePixelShader(&b, None, Some(&mut ps))?;
            Ok(ps.unwrap())
        }
    };
    let vs = unsafe {
        let b = compile_shader(s!("vs_main"), s!("vs_5_0"));
        let mut s_out = None;
        device.CreateVertexShader(&b, None, Some(&mut s_out))?;
        s_out.unwrap()
    };
    let ps_down         = mk_ps(s!("ps_downscale"))?;
    let ps_copy         = mk_ps(s!("ps_copy"))?;
    let ps_extrap       = mk_ps(s!("ps_extrap"))?;
    let ps_dualpyr_4tap = mk_ps(s!("ps_dualpyr_4tap"))?;
    logln!("[DX11] Compiled all 5 DualPyr HLSL shaders in {:.0}ms!", t_sh.elapsed().as_secs_f64() * 1000.0);

    let (sampler, cb) = unsafe {
        let s_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ..Default::default()
        };
        let mut samp = None;
        device.CreateSamplerState(&s_desc, Some(&mut samp))?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<ParamsCB>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let mut cb = None;
        device.CreateBuffer(&cb_desc, None, Some(&mut cb))?;
        (samp.unwrap(), cb.unwrap())
    };

    let make_tex = |w: u32, h: u32, fmt: DXGI_FORMAT, bind: u32, usage: D3D11_USAGE, cpu: u32| -> windows::core::Result<ID3D11Texture2D> {
        unsafe {
            let td = D3D11_TEXTURE2D_DESC {
                Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: fmt,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: usage, BindFlags: bind, CPUAccessFlags: cpu, MiscFlags: 0,
            };
            let mut t = None;
            device.CreateTexture2D(&td, None, Some(&mut t))?;
            Ok(t.unwrap())
        }
    };

    fn resources<T, const N: usize>(
        make: impl FnMut(usize) -> windows::core::Result<T>,
    ) -> windows::core::Result<[T; N]> {
        let items = (0..N).map(make).collect::<windows::core::Result<Vec<_>>>()?;
        Ok(items.try_into().unwrap_or_else(|_| unreachable!()))
    }

    const RING_N: usize = 16;
    let mut t_ring: [ID3D11Texture2D; RING_N] = resources(|_| {
        make_tex(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE.0 as u32, D3D11_USAGE_DEFAULT, 0)
    })?;
    let mut srv_ring: [ID3D11ShaderResourceView; RING_N] = resources(|idx| unsafe {
        let mut s = None;
        device.CreateShaderResourceView(&t_ring[idx], None, Some(&mut s))?;
        Ok(s.unwrap())
    })?;
    let down_bind = (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32;
    let d_ring: [ID3D11Texture2D; RING_N] = resources(|_| {
        make_tex(ENC_W as u32, ENC_H as u32, DXGI_FORMAT_B8G8R8A8_UNORM, down_bind, D3D11_USAGE_DEFAULT, 0)
    })?;
    let rtv_d_ring: [ID3D11RenderTargetView; RING_N] = resources(|idx| unsafe {
        let mut r = None; device.CreateRenderTargetView(&d_ring[idx], None, Some(&mut r))?; Ok(r.unwrap())
    })?;
    let srv_d_ring: [ID3D11ShaderResourceView; RING_N] = resources(|idx| unsafe {
        let mut s = None; device.CreateShaderResourceView(&d_ring[idx], None, Some(&mut s))?; Ok(s.unwrap())
    })?;
    let stage_tex: [ID3D11Texture2D; 2] = resources(|_| {
        make_tex(ENC_W as u32, ENC_H as u32, DXGI_FORMAT_B8G8R8A8_UNORM, 0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32)
    })?;

    // 2-slot dynamic 192x128 RGBA16F GPU textures for DualPyr (2x less VRAM & PCIe/LPDDR5X bandwidth!)
    let mk_dyn_pair = || -> windows::core::Result<([ID3D11Texture2D; 2], [ID3D11ShaderResourceView; 2])> {
        let ts: [ID3D11Texture2D; 2] = resources(|_| {
            make_tex(
                OUT_W as u32, OUT_H as u32, DXGI_FORMAT_R16G16B16A16_FLOAT,
                D3D11_BIND_SHADER_RESOURCE.0 as u32, D3D11_USAGE_DYNAMIC, D3D11_CPU_ACCESS_WRITE.0 as u32,
            )
        })?;
        let srvs: [ID3D11ShaderResourceView; 2] = resources(|idx| unsafe {
            let mut s = None; device.CreateShaderResourceView(&ts[idx], None, Some(&mut s))?; Ok(s.unwrap())
        })?;
        Ok((ts, srvs))
    };
    let (tex_fl_a, srv_fl_a) = mk_dyn_pair()?;
    let (tex_fl_b, srv_fl_b) = mk_dyn_pair()?;
    let (tex_c_lg, srv_c_lg) = mk_dyn_pair()?;

    let mut qpc_freq_i: i64 = 1;
    let mut qpc_origin_i: i64 = 0;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut qpc_freq_i);
        let _ = QueryPerformanceCounter(&mut qpc_origin_i);
    }
    let qpc_freq = (qpc_freq_i.max(1)) as f64;
    let qpc_now_s = || -> f64 {
        let mut c: i64 = 0;
        unsafe { let _ = QueryPerformanceCounter(&mut c); }
        (c - qpc_origin_i) as f64 / qpc_freq
    };
    let qpc_raw_to_s = |raw: i64| -> f64 { (raw - qpc_origin_i) as f64 / qpc_freq };

    let t_init_ring = Instant::now();
    let mut ring_id: [u64; RING_N] = [0; RING_N];
    let mut ring_gen: [u64; RING_N] = [0; RING_N];
    let mut ring_t: [Instant; RING_N] = [t_init_ring; RING_N];
    let mut ring_qpc_s: [f64; RING_N] = [0.0; RING_N];
    let mut ring_wr: usize = 0;

    let mut stage_id: [u64; 2] = [0; 2];
    let mut stage_gen: [u64; 2] = [0; 2];
    let mut stage_t: [Instant; 2] = [t_init_ring; 2];
    let mut stage_pending: [bool; 2] = [false; 2];
    let mut stage_wr: usize = 0;

    #[derive(Clone, Copy, Default)]
    struct FlowSlot {
        valid: bool,
        gen: u64,
        id_a: u64,
        id_b: u64,
        slot_a: usize,
        slot_b: usize,
        qpc_a: f64,
        qpc_b: f64,
        scene_cut: bool,
    }

    // Keep pending NPU responses from a failed device in a different epoch.
    let mut capture_gen = state.generation;
    state.generation = state.generation.wrapping_add(1 << 32);
    let mut flow_slots: [FlowSlot; 2] = [FlowSlot::default(); 2];
    let mut last_disp_flow_slot: usize = 0;
    let mut fallback_slot: usize = 0;
    let mut fallback_qpc: f64 = 0.0;
    let mut active_id_b: u64 = 0;
    let mut ema_pipe_s: f64 = 0.015;
    let mut lag_d_s: f64 = 0.038;
    let mut lag_ramp: f64 = 1.0;
    let mut ramp_dir: i8 = 0;
    let mut has_uploaded_flow: bool = false;
    let mut is_idle_static: bool = false;
    let mut static_since: Option<Instant> = None;
    let mut idle_motion_score: u8 = 0;

    let mut lat_log_t = Instant::now();
    let mut scene_age_sum: f64 = 0.0;
    let mut scene_age_cnt: u64 = 0;
    let mut recv_wait_sum: f64 = 0.0;
    let mut stage_wait_sum: f64 = 0.0;
    let mut stage_wait_cnt: u64 = 0;
    let mut npu_win_sum: f64 = 0.0;
    let mut npu_only_win_sum: f64 = 0.0;
    let mut cpu_glue_win_sum: f64 = 0.0;
    let mut npu_win_cnt: u64 = 0;
    let mut prev_p_s: f64 = 0.0;
    let mut prev_s_s: f64 = 0.0;
    let mut has_prev_p: bool = false;
    let mut mot_errs: Vec<f64> = Vec::with_capacity(256);
    let mut mot_repeats: u64 = 0;
    let mut mot_early_clamps: u64 = 0;
    let mut mot_evictions: u64 = 0;

    if !ready_file.is_empty() {
        let _ = std::fs::write(&ready_file, "READY\n");
    }

    let mut vp_full = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: width as f32, Height: height as f32, MinDepth: 0.0, MaxDepth: 1.0 };
    let vp_down = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: ENC_W as f32, Height: ENC_H as f32, MinDepth: 0.0, MaxDepth: 1.0 };

    let t_start = Instant::now();
    let mut last_cap = t_start;
    let mut last_present = t_start;
    let mut next_adaptive_tick = t_start;
    let mut ema_dt_s: f64 = 1.0 / 45.0;
    let mut real_frames: u64 = 0;
    let mut out_frames: u64 = 0;
    let mut fps_win_t = t_start;
    let mut fps_win_real: u64 = 0;
    let mut fps_win_out: u64 = 0;
    let mut disp_real_fps: i32 = 0;
    let mut disp_out_fps: i32 = 0;
    let mut npu_ms_sum: f64 = 0.0;
    let mut gpu_ms_sum: f64 = 0.0;
    let mut npu_runs: u64 = 0;
    let mut in_flight = state.pending;
    let mut in_flight_since: Instant = t_start;
    let mut watchdog_hidden: bool = false;
    let mut bgra_pool = vec![0u8; ENC_W * ENC_H * 4];
    let mut pack_pool = vec![0u16; OUT_PACK_LEN];
    let mut active: bool = !start_hidden;
    let mut window_shown: bool = !start_hidden && !window_mode;
    if start_hidden {
        unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
    }
    let mut split_mode: bool = false;
    let mut menu_open: bool = false;
    let mut menu_sel: i32 = 0;
    let mut graph_ring: [f32; 64] = [11.1; 64];
    let mut last_toggle_t = t_start - Duration::from_secs(1);
    let mut last_nav_t = t_start - Duration::from_secs(1);
    let mut prev_pad_combo: bool = false;
    let mut prev_menu_combo: bool = false;
    let mut warmup_frames: u32 = 0;
    let mut rumble_until: Option<Instant> = None;
    let mut profiles = load_profiles();
    let mut current_game_exe = selection.target.as_ref().map(|t| t.exe.clone());
    let mut last_profile_poll = t_start - Duration::from_secs(2);

    let persist_settings = |profiles: &mut BTreeMap<String, ProfileCfg>,
                            current_game_exe: &Option<String>,
                            mode_idx: i32,
                            show_graph: bool,
                            show_fps: i32| {
        save_cfg(mode_idx, show_graph, show_fps);
        if let Some(exe) = current_game_exe {
            profiles.insert(exe.clone(), ProfileCfg { mode_idx, show_graph, show_fps });
            save_profiles(profiles);
        }
    };

    let pulse_rumble = |rumble_until: &mut Option<Instant>, strength: u16| {
        unsafe {
            let vib = XINPUT_VIBRATION { wLeftMotorSpeed: strength, wRightMotorSpeed: strength / 2 };
            let _ = XInputSetState(0, &vib);
        }
        *rumble_until = Some(Instant::now() + Duration::from_millis(55));
    };

    let hi_timer = unsafe {
        CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, 0x001F0003).ok()
    };

    overlay.timer = hi_timer;
    let sleep_hr = |dur: Duration, wake_on_npu: bool| {
        if let Some(h) = hi_timer {
            let due_100ns = -((dur.as_nanos() / 100).max(1) as i64);
            unsafe {
                if SetWaitableTimer(h, &due_100ns, 0, None, None, false).is_ok() {
                    if wake_on_npu {
                        if let Some(ev) = npu_event {
                            let handles = [h, ev];
                            WaitForMultipleObjects(&handles, false, INFINITE);
                            return;
                        }
                    }
                    WaitForSingleObject(h, INFINITE);
                    return;
                }
            }
        }
        std::thread::sleep(dur);
    };

    let hk_ctrl_alt = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
    let hk_alt = MOD_ALT | MOD_NOREPEAT;
    let mut hotkeys = vec![
        (1, hk_ctrl_alt, b'S' as u32),
        (2, hk_ctrl_alt, b'2' as u32),
        (3, hk_ctrl_alt, b'3' as u32),
        (4, hk_ctrl_alt, b'Q' as u32),
        (5, hk_ctrl_alt, b'C' as u32),
        (6, hk_ctrl_alt, b'M' as u32),
        (11, hk_alt, 0x21),
        (16, hk_alt, 0x22),
    ];
    if window_mode {
        hotkeys.push((17, hk_ctrl_alt, b'W' as u32));
        window_mode::tip(hwnd, "Select a window with Ctrl+Alt+W");
        logln!("[WGC] Waiting for Ctrl+Alt+W");
    }
    let mut hk_ok = 0usize;
    let mut hk_err = 0u32;
    unsafe {
        for &(id, mods, vk) in &hotkeys {
            if RegisterHotKey(hwnd, id, mods, vk).is_ok() { overlay.registered.push(id); hk_ok += 1; }
            else {
                if hk_err == 0 { hk_err = GetLastError().0; }
                if id == 17 {
                    logln!("[WGC] Ctrl+Alt+W unavailable");
                    show_msg_box("Ally FrameGen", "Ctrl+Alt+W unavailable. Use Select foreground window in the tray menu.", false);
                }
            }
        }
    }
    logln!(
        "[Ally FrameGen] DualPyr v4-Fast 384x256 + 1-Pass 4-Tap CLAMP LIVE (mode={mode_idx}, hidden={start_hidden}, hk={hk_ok}/{} err={hk_err}, Alt+PgUp=toggle, Alt+PgDn=menu) at {width}x{height}!",
        hotkeys.len()
    );
    let mut dumped_frame = false;
    let mut interp_frames_seen: u32 = 0;

    let null_srvs_8: [Option<ID3D11ShaderResourceView>; 8] = Default::default();
    let mut npu_err_streak: u32 = 0;
    let mut should_quit = false;

    macro_rules! reset_window_frames {
        () => {{
            unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
            window_shown = false;
            warmup_frames = if active { 3 } else { 1 };
            capture_gen = capture_gen.wrapping_add(1);
            ring_gen.fill(0);
            stage_pending.fill(false);
            flow_slots.fill(FlowSlot::default());
            has_uploaded_flow = false;
            has_prev_p = false;
            active_id_b = 0;
            idle_motion_score = 0;
            is_idle_static = false;
            static_since = None;
            watchdog_hidden = false;
            next_adaptive_tick = Instant::now();
            ema_dt_s = 1.0 / 45.0;
            fps_win_t = Instant::now();
            fps_win_real = 0;
            fps_win_out = 0;
        }};
    }
    loop {
        if should_quit || (duration_s > 0.0 && t_start.elapsed().as_secs_f64() >= duration_s) {
            break;
        }

        if !window_mode && last_profile_poll.elapsed() >= Duration::from_secs(1) {
            last_profile_poll = Instant::now();
            if let Some(exe) = game_exe(unsafe { GetForegroundWindow() }) {
                if current_game_exe.as_deref() != Some(exe.as_str()) {
                    if let Some(&prof) = profiles.get(&exe) {
                        if mode_override.is_none() { mode_idx = prof.mode_idx; }
                        show_graph = prof.show_graph;
                        show_fps = prof.show_fps;
                        logln!("[Ally FrameGen] Loaded profile [{exe}]: mode={mode_idx} graph={show_graph} fps={show_fps}");
                    } else {
                        logln!("[Ally FrameGen] Active game [{exe}] (using global defaults)");
                    }
                    current_game_exe = Some(exe);
                }
            }
        }

        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if let Some(t_end) = rumble_until {
            if Instant::now() >= t_end {
                unsafe {
                    let vib = XINPUT_VIBRATION { wLeftMotorSpeed: 0, wRightMotorSpeed: 0 };
                    let _ = XInputSetState(0, &vib);
                }
                rumble_until = None;
            }
        }

        unsafe {
            let mut st = XINPUT_STATE::default();
            if XInputGetState(0, &mut st) == 0 {
                let btns = st.Gamepad.wButtons.0;
                let back  = (btns & XINPUT_GAMEPAD_BACK.0) != 0;
                let start = (btns & XINPUT_GAMEPAD_START.0) != 0;
                let r3    = (btns & XINPUT_GAMEPAD_RIGHT_THUMB.0) != 0;
                let up    = (btns & XINPUT_GAMEPAD_DPAD_UP.0) != 0;
                let down  = (btns & XINPUT_GAMEPAD_DPAD_DOWN.0) != 0;
                let left  = (btns & XINPUT_GAMEPAD_DPAD_LEFT.0) != 0;
                let right = (btns & XINPUT_GAMEPAD_DPAD_RIGHT.0) != 0;
                let btn_a = (btns & XINPUT_GAMEPAD_A.0) != 0;
                let btn_b = (btns & XINPUT_GAMEPAD_B.0) != 0;

                if back && start {
                    if !prev_menu_combo { PENDING_ACTION.store(6, Ordering::Relaxed); prev_menu_combo = true; }
                } else { prev_menu_combo = false; }

                if back && r3 {
                    if !prev_pad_combo { PENDING_ACTION.store(1, Ordering::Relaxed); prev_pad_combo = true; }
                } else { prev_pad_combo = false; }

                if menu_open {
                    if last_nav_t.elapsed() > Duration::from_millis(180) {
                        if up {
                            menu_sel = (menu_sel + 5) % 6;
                            last_nav_t = Instant::now();
                            pulse_rumble(&mut rumble_until, 12000);
                        } else if down {
                            menu_sel = (menu_sel + 1) % 6;
                            last_nav_t = Instant::now();
                            pulse_rumble(&mut rumble_until, 12000);
                        } else if left || right || btn_a {
                            last_nav_t = Instant::now();
                            pulse_rumble(&mut rumble_until, 22000);
                            match menu_sel {
                                0 => {
                                    const ORDER: [i32; 7] = [0, 1, 5, 6, 2, 3, 4];
                                    let pos = ORDER.iter().position(|&m| m == mode_idx).unwrap_or(0);
                                    mode_idx = ORDER[if left { (pos + 6) % 7 } else { (pos + 1) % 7 }];
                                }
                                1 => { split_mode = !split_mode; }
                                2 => { show_graph = !show_graph; }
                                3 => { show_fps = if show_fps != 0 { 0 } else { 1 }; }
                                4 => {
                                    autostart_on = set_autostart(!autostart_on);
                                    AUTOSTART_STATE.store(autostart_on, Ordering::Relaxed);
                                }
                                5 => { PENDING_ACTION.store(1, Ordering::Relaxed); }
                                _ => {}
                            }
                            persist_settings(&mut profiles, &current_game_exe, mode_idx, show_graph, show_fps);
                        } else if btn_b {
                            menu_open = false;
                            last_nav_t = Instant::now();
                            if !active {
                                window_shown = false;
                                let _ = ShowWindow(hwnd, SW_HIDE);
                            }
                        }
                    }
                } else {
                    if back && up && mode_idx != 1 { PENDING_ACTION.store(3, Ordering::Relaxed); }
                    if back && down && mode_idx != 0 { PENDING_ACTION.store(2, Ordering::Relaxed); }
                }
            }
        }

        let act = PENDING_ACTION.swap(0, Ordering::Relaxed);
        match act {
            1 => {
                if last_toggle_t.elapsed() > Duration::from_millis(300) {
                    last_toggle_t = Instant::now();
                    if active {
                        // Instant clean OFF (avoids wavy forward-extrapolation ramp on fast cameras like Forza!)
                        pulse_rumble(&mut rumble_until, 14000);
                        active = false; ramp_dir = 0; lag_ramp = 1.0;
                        if !menu_open { window_shown = false; unsafe { let _ = ShowWindow(hwnd, SW_HIDE); } }
                        logln!("[Ally FrameGen] Toggled active=false (clean instant)");
                    } else {
                        // Clean direct interpolation ON after 3-frame warmup (zero wavy ps_extrap bridge!)
                        active = true; lag_ramp = 1.0; ramp_dir = 0;
                        pulse_rumble(&mut rumble_until, 26000);
                        window_shown = false; warmup_frames = 3;
                        capture_gen = capture_gen.wrapping_add(1);
                        stage_pending = [false; 2];
                        flow_slots = [FlowSlot::default(); 2];
                        has_uploaded_flow = false; active_id_b = 0; has_prev_p = false;
                        unsafe {
                            if window_mode || !menu_open { let _ = ShowWindow(hwnd, SW_HIDE); }
                            desktop = None;
                        }
                        logln!("[Ally FrameGen] Toggled active=true (clean direct)");
                    }
                }
            }
            2 => {
                mode_idx = 0; pulse_rumble(&mut rumble_until, 18000);
                persist_settings(&mut profiles, &current_game_exe, mode_idx, show_graph, show_fps);
                logln!("[Ally FrameGen] Mode=2X");
            }
            3 => {
                mode_idx = 1; pulse_rumble(&mut rumble_until, 24000);
                persist_settings(&mut profiles, &current_game_exe, mode_idx, show_graph, show_fps);
                logln!("[Ally FrameGen] Mode=3X");
            }
            4 => { logln!("[Ally FrameGen] Exiting on Ctrl+Alt+Q."); should_quit = true; }
            5 => { split_mode = !split_mode; pulse_rumble(&mut rumble_until, 20000); logln!("[Ally FrameGen] Split={split_mode}"); }
            7 => {
                autostart_on = set_autostart(!autostart_on);
                AUTOSTART_STATE.store(autostart_on, Ordering::Relaxed);
                logln!("[Ally FrameGen] Autostart={autostart_on}");
            }
            8 => {
                logln!("[Ally FrameGen] Opening GitHub releases: {GITHUB_RELEASES_URL}");
                open_github_releases();
            }
            6 => {
                if last_toggle_t.elapsed() > Duration::from_millis(250) {
                    menu_open = !menu_open; last_toggle_t = Instant::now();
                    pulse_rumble(&mut rumble_until, 20000);
                    if menu_open && !active {
                        window_shown = false; warmup_frames = 1;
                        desktop = None;
                    } else if !menu_open && !active {
                        window_shown = false;
                        unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
                    }
                    logln!("[Ally FrameGen] Menu open={menu_open}");
                }
            }
            _ => {}
        }
        if should_quit { break; }
        state.cfg = ProfileCfg { mode_idx, show_graph, show_fps };
        state.active = active;

        if window_mode {
            if act == 10 {
                selection.delayed = Some(Instant::now() + Duration::from_secs(3));
                window_mode::tip(hwnd, "Switch to your game within 3 seconds");
            }
            let expired = selection.target.as_ref().is_some_and(|t| !t.alive());
            let due = selection.delayed.is_some_and(|at| Instant::now() >= at);
            if act == 9 || act == 11 || due || expired {
                reset_window_frames!();
                menu_open = false;
                current_game_exe = None;
                match selection.change(act == 11 || (expired && !due && act != 9)) {
                    Err(e) => {
                        logln!("[WGC] Selection rejected: {e}");
                        window_mode::tip(hwnd, "Cannot capture this window. Select another with Ctrl+Alt+W");
                    }
                    Ok(()) => {
                        current_game_exe = selection.target.as_ref().map(|t| t.exe.clone());
                        let profile = current_game_exe.as_ref().and_then(|exe| profiles.get(exe)).copied();
                        let cfg = window_mode::settings(global_cfg, profile, mode_override);
                        (mode_idx, show_graph, show_fps) = (cfg.mode_idx, cfg.show_graph, cfg.show_fps);
                        logln!("[WGC] Selected={:?}, mode={mode_idx}", current_game_exe);
                        window_mode::tip(hwnd, if current_game_exe.is_some() { "Window selected" } else { "Select a window with Ctrl+Alt+W" });
                    }
                }
            }
            let visible = selection.visible(hwnd, active || menu_open);
            if visible != selection.bounds {
                let resized = window_mode::needs_restart(selection.bounds, visible);
                if resized {
                    reset_window_frames!();
                    if let Some(old) = selection.capture.take() {
                        logln!("[WGC] Session stopped, discarded={}", old.discarded);
                    }
                }
                selection.bounds = visible;
                if let Some(r) = visible {
                    if resized {
                        logln!("[WGC] Starting at {r:?}");
                        window_mode::tip(hwnd, "Capturing selected window");
                    }
                    unsafe {
                        SetWindowPos(hwnd, HWND_TOPMOST, r.x, r.y, r.width as i32, r.height as i32, SWP_NOACTIVATE)?;
                    }
                } else {
                    window_mode::tip(hwnd, "Paused - focus the game and enable FG");
                }
            }
            if visible.is_none() {
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
        }
        if !active && !menu_open {
            desktop = None;
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }

        let win_dt = fps_win_t.elapsed().as_secs_f64();
        if win_dt >= 0.5 {
            disp_real_fps = ((fps_win_real as f64) / win_dt).round() as i32;
            disp_out_fps = ((fps_win_out as f64) / win_dt).round() as i32;
            fps_win_t = Instant::now();
            fps_win_real = 0;
            fps_win_out = 0;
        }

        let (overlay_x, overlay_y) = selection.bounds.map_or((0,0), |r| (r.x,r.y));
        if !window_mode && desktop.is_none() {
            desktop = capture::Desktop::open(&device).ok();
            if desktop.is_none() {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
        }
        let result = if window_mode {
            selection.frame(&device, qpc_freq)
        } else {
            desktop.as_ref().unwrap().next_frame()
        };
        let frame = match result {
            Ok(frame) => frame,
            Err(err) => {
                if window_mode {
                    unsafe { device.GetDeviceRemovedReason()?; }
                    logln!("[WGC] Capture failed: {err}. Retrying in 2s");
                    selection.retry = Some(Instant::now() + Duration::from_secs(2));
                    window_mode::tip(hwnd, "Capture failed. Retrying. Ctrl+Alt+W to clear");
                    reset_window_frames!();
                    selection.capture = None;
                    selection.bounds = None;
                    continue;
                }
                logln!("[DX11] Capture lost: {err}, retrying");
                unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
                desktop = None;
                window_shown = false;
                warmup_frames = 3;
                capture_gen = capture_gen.wrapping_add(1);
                stage_pending = [false; 2];
                flow_slots = [FlowSlot::default(); 2];
                has_uploaded_flow = false;
                active_id_b = 0;
                has_prev_p = false;
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
        };
        // Do not paint an old frame over a changed non-client area.
        if selection.capture.as_ref().is_some_and(|capture| capture.invalid_geometry) {
            if window_shown {
                reset_window_frames!();
                logln!("[WGC] Waiting for matching client bounds");
            }
            std::thread::sleep(Duration::from_millis(4));
            continue;
        }
        let acquired_slot = ring_wr;
        let acquired_qpc_raw = frame.as_ref().map_or(0, |f| f.qpc);
        let acquired = frame.is_some();
        if let Some(frame) = frame {
            if frame.width != width || frame.height != height {
                unsafe {
                    logln!("[DX11] Resolution changed {}x{} -> {}x{}, resizing SwapChain & ring!", width, height, frame.width, frame.height);
                    width = frame.width;
                    height = frame.height;
                    t_ring = resources(|_| {
                        make_tex(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE.0 as u32, D3D11_USAGE_DEFAULT, 0)
                    })?;
                    srv_ring = resources(|idx| {
                        let mut s = None; device.CreateShaderResourceView(&t_ring[idx], None, Some(&mut s))?; Ok(s.unwrap())
                    })?;
                    ctx.OMSetRenderTargets(None, None);
                    ctx.PSSetShaderResources(0, Some(&null_srvs_8));
                    drop(rtv_back);
                    swap_chain.ResizeBuffers(3, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(sc_flags as i32))?;
                    let bb: ID3D11Texture2D = swap_chain.GetBuffer(0)?;
                    let mut new_rtv = None;
                    device.CreateRenderTargetView(&bb, None, Some(&mut new_rtv))?;
                    rtv_back = new_rtv.unwrap();
                    vp_full = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: width as f32, Height: height as f32, MinDepth: 0.0, MaxDepth: 1.0 };
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, overlay_x, overlay_y, width as i32, height as i32, SWP_NOACTIVATE | SWP_HIDEWINDOW);
                    window_shown = false; warmup_frames = 3;
                    capture_gen = capture_gen.wrapping_add(1);
                    stage_pending = [false; 2]; flow_slots = [FlowSlot::default(); 2];
                    has_uploaded_flow = false; active_id_b = 0; has_prev_p = false;
                }
            }
            ring_wr = (ring_wr + 1) & (RING_N - 1);
            frame.copy_to(&ctx, &t_ring[acquired_slot]);
        }

        if acquired {
            let now = Instant::now();
            let now_qpc = qpc_now_s();
            let src_qpc = if acquired_qpc_raw > 0 {
                let lp = qpc_raw_to_s(acquired_qpc_raw);
                let age = now_qpc - lp;
                if age >= 0.0 && age < 0.200 { lp } else { now_qpc }
            } else {
                now_qpc
            };
            let raw_dt = now.duration_since(last_cap).as_secs_f64();
            if raw_dt > 0.200 && real_frames > 0 {
                capture_gen = capture_gen.wrapping_add(1);
                stage_pending = [false; 2];
                flow_slots = [FlowSlot::default(); 2];
                active_id_b = 0; has_prev_p = false;
                next_adaptive_tick = now;
            } else {
                let dt = raw_dt.clamp(0.008, 0.100);
                ema_dt_s = ema_dt_s * 0.78 + dt * 0.22;
            }
            last_cap = now;
            real_frames += 1;
            fps_win_real += 1;

            ring_id[acquired_slot] = real_frames;
            ring_gen[acquired_slot] = capture_gen;
            ring_t[acquired_slot] = now;
            ring_qpc_s[acquired_slot] = src_qpc;
            fallback_slot = acquired_slot;
            fallback_qpc = src_qpc;

            if active {
                let t_g0 = Instant::now();
                let sw = stage_wr;
                stage_wr ^= 1;
                unsafe {
                    ctx.PSSetShaderResources(0, Some(&null_srvs_8));
                    ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                    ctx.VSSetShader(&vs, None);
                    ctx.PSSetShader(&ps_down, None);
                    ctx.PSSetSamplers(0, Some(&[Some(sampler.clone())]));
                    ctx.PSSetShaderResources(0, Some(&[Some(srv_ring[acquired_slot].clone())]));
                    ctx.RSSetViewports(Some(&[vp_down]));
                    ctx.OMSetRenderTargets(Some(&[Some(rtv_d_ring[acquired_slot].clone())]), None);
                    ctx.Draw(3, 0);
                    ctx.OMSetRenderTargets(None, None);
                    ctx.CopyResource(&stage_tex[sw], &d_ring[acquired_slot]);
                    if pipeline_mode == 2 { ctx.Flush(); }
                }
                gpu_ms_sum += t_g0.elapsed().as_secs_f64() * 1000.0;
                stage_id[sw] = real_frames;
                stage_gen[sw] = capture_gen;
                stage_t[sw] = now;
                stage_pending[sw] = true;
            }
            if warmup_frames > 0 { warmup_frames -= 1; }
        }

        // Anti-freeze Watchdog: if NPU stalls >350ms, hide topmost overlay immediately so game NEVER freezes!
        if active && in_flight && in_flight_since.elapsed() > Duration::from_millis(350) {
            if window_shown {
                unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
                window_shown = false;
                watchdog_hidden = true;
                logln!("[WATCHDOG] NPU stalled >350ms -> hiding overlay so game stays responsive!");
            }
        }

        // Poll NPU worker output -> upload 3 tiny 192x128 RGBA16F textures (flowA, flowB, c_logits)!
        if active && in_flight && (pipeline_mode >= 1 || acquired) {
            if let Ok(mut res) = rx_out.try_recv() {
                in_flight = false;
                state.pending = false;
                watchdog_hidden = false;
                let recv_wait_ms = res.done_at.elapsed().as_secs_f64() * 1000.0;
                std::mem::swap(&mut bgra_pool, &mut res.bgra_recycled);
                let recycle_pack = res.out_pack;

                if window_mode && res.gen != capture_gen {
                    pack_pool = recycle_pack;
                    continue;
                }
                if let Some(err) = res.error {
                    npu_err_streak += 1;
                    logln!("[Ally FrameGen] Inference error ({npu_err_streak}/5): {err}");
                    if npu_err_streak >= 5 {
                        active = false; ramp_dir = 0; lag_ramp = 1.0; window_shown = false;
                        unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
                        show_msg_box("Ally FrameGen DualPyr — Inference Error", &format!("NPU inference failed repeatedly:\n\n{err}"), true);
                        npu_err_streak = 0;
                    }
                } else {
                    npu_err_streak = 0;
                }

                if res.gen == capture_gen && res.ready {
                    let prev_idle = is_idle_static;
                    let at_zero = update_idle_motion_score(&mut idle_motion_score, res.is_static, res.mean_diff);
                    let treat_as_static = if prev_idle {
                        // Once idle, stay idle until leaky-bucket reaches full wakeup (8)
                        idle_motion_score < 8
                    } else {
                        // While active, enter idle as soon as score drains to 0
                        at_zero
                    };
                    is_idle_static = treat_as_static;
                    if treat_as_static { static_since.get_or_insert_with(Instant::now); } else { static_since = None; }
                    let find_slot = |gid: u64, fid: u64| -> Option<usize> {
                        (0..RING_N).find(|&s| ring_gen[s] == gid && ring_id[s] == fid && fid > 0)
                    };
                    if treat_as_static {
                        if let Some(sb) = find_slot(res.gen, res.pair_b) {
                            if ring_qpc_s[sb] >= fallback_qpc {
                                fallback_slot = sb;
                                fallback_qpc = ring_qpc_s[sb];
                            }
                            active_id_b = active_id_b.max(res.pair_b);
                        }
                    } else if let (Some(sa), Some(sb)) = (find_slot(res.gen, res.pair_a), find_slot(res.gen, res.pair_b)) {
                        if res.pair_b >= active_id_b {
                            npu_ms_sum += res.npu_ms;
                            npu_runs += 1;
                            npu_win_sum += res.npu_ms;
                            npu_only_win_sum += res.npu_only_ms;
                            cpu_glue_win_sum += res.cpu_glue_ms;
                            npu_win_cnt += 1;
                            recv_wait_sum += recv_wait_ms;

                            let wr_f = if !use_two_slots {
                                0
                            } else if !flow_slots[0].valid {
                                0
                            } else if !flow_slots[1].valid {
                                1
                            } else {
                                last_disp_flow_slot ^ 1
                            };

                            // Upload 3 tiny 192x128 RGBA16F maps (half bandwidth vs RGBA32F, ZERO GPU prep passes!)
                            let upload_rgba16f = |tex: &ID3D11Texture2D, src: &[u16]| unsafe {
                                let mut mp = D3D11_MAPPED_SUBRESOURCE::default();
                                ctx.Map(tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mp))?;
                                let pitch = mp.RowPitch as usize;
                                for y in 0..OUT_H {
                                    std::ptr::copy_nonoverlapping(
                                        src.as_ptr().add(y * OUT_W * 4) as *const u8,
                                        (mp.pData as *mut u8).add(y * pitch),
                                        OUT_W * 8,
                                    );
                                }
                                ctx.Unmap(tex, 0);
                                windows::core::Result::Ok(())
                            };
                            upload_rgba16f(&tex_fl_a[wr_f], &recycle_pack[0..OUT_HW * 4])?;
                            upload_rgba16f(&tex_fl_b[wr_f], &recycle_pack[OUT_HW * 4..2 * OUT_HW * 4])?;
                            upload_rgba16f(&tex_c_lg[wr_f], &recycle_pack[2 * OUT_HW * 4..3 * OUT_HW * 4])?;

                            flow_slots[wr_f] = FlowSlot {
                                valid: true,
                                gen: res.gen,
                                id_a: res.pair_a,
                                id_b: res.pair_b,
                                slot_a: sa,
                                slot_b: sb,
                                qpc_a: ring_qpc_s[sa],
                                qpc_b: ring_qpc_s[sb],
                                scene_cut: res.scene_cut,
                            };
                            active_id_b = res.pair_b;
                            let pipe_s = (qpc_now_s() - ring_qpc_s[sb]).clamp(0.005, 0.100);
                            ema_pipe_s = ema_pipe_s * 0.85 + pipe_s * 0.15;
                            let target_d = (ema_dt_s + ema_pipe_s + 0.002).clamp(0.015, 0.160);
                            lag_d_s = if has_uploaded_flow { lag_d_s * 0.95 + target_d * 0.05 } else { target_d };
                            has_uploaded_flow = true;
                        }
                    }
                }
                pack_pool = recycle_pack;
            }
        }

        // Dispatch next staged 384x256 BGRA frame to NPU worker
        if active && !in_flight && (pipeline_mode == 2 || acquired) {
            let pick_slot = if pipeline_mode == 2 {
                match (stage_pending[0] && stage_gen[0] == capture_gen, stage_pending[1] && stage_gen[1] == capture_gen) {
                    (true, true) => Some(if stage_id[0] >= stage_id[1] { 0 } else { 1 }),
                    (true, false) => Some(0),
                    (false, true) => Some(1),
                    (false, false) => None,
                }
            } else {
                let prev_s = stage_wr;
                if stage_pending[prev_s] && stage_gen[prev_s] == capture_gen { Some(prev_s) } else { None }
            };
            if let Some(sr) = pick_slot {
                let mapped_ok = unsafe {
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    let hr = ctx.Map(&stage_tex[sr], 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut mapped));
                    if let Err(err) = hr {
                        if err.code() != DXGI_ERROR_WAS_STILL_DRAWING { return Err(err); }
                        false
                    } else {
                        let pitch = mapped.RowPitch as usize;
                        let src_ptr = mapped.pData as *const u8;
                        for y in 0..ENC_H {
                            std::ptr::copy_nonoverlapping(
                                src_ptr.add(y * pitch),
                                bgra_pool.as_mut_ptr().add(y * ENC_W * 4),
                                ENC_W * 4,
                            );
                        }
                        ctx.Unmap(&stage_tex[sr], 0);
                        true
                    }
                };
                if mapped_ok {
                    let sent_id = stage_id[sr];
                    let sent_gen = stage_gen[sr];
                    for k in 0..2 {
                        if stage_pending[k] && stage_gen[k] == sent_gen && stage_id[k] <= sent_id {
                            stage_pending[k] = false;
                        }
                    }
                    stage_wait_sum += stage_t[sr].elapsed().as_secs_f64() * 1000.0;
                    stage_wait_cnt += 1;
                    if bgra_pool.len() != ENC_W * ENC_H * 4 { bgra_pool.resize(ENC_W * ENC_H * 4, 0); }
                    if pack_pool.len() != OUT_PACK_LEN { pack_pool.resize(OUT_PACK_LEN, 0); }
                    let send_bgra = std::mem::take(&mut bgra_pool);
                    let send_pack = std::mem::take(&mut pack_pool);
                    if tx_in.send((sent_gen, sent_id, send_bgra, send_pack)).is_ok() {
                        in_flight = true;
                        state.pending = true;
                        in_flight_since = Instant::now();
                    }
                }
            }
        }

        // Unified Fractional-Clock Pacing & 1-Pass 4-Tap Present
        if warmup_frames == 0 && (has_uploaded_flow || !active || real_frames > 0) {
            let base_fps = (1.0 / ema_dt_s).clamp(12.0, 120.0);
            let static_throttle = active
                && is_idle_static
                && !menu_open
                && static_since.map(|t| t.elapsed() >= Duration::from_millis(600)).unwrap_or(false);
            let target_fps: f64 = if !active {
                base_fps.clamp(24.0, 60.0)
            } else if static_throttle {
                30.0
            } else {
                match mode_idx {
                    0 => (base_fps * 2.0).clamp(24.0, 120.0),
                    1 => (base_fps * 3.0).clamp(36.0, 120.0),
                    5 => (base_fps * 4.0).clamp(48.0, 120.0),
                    6 => 60.0,
                    2 => 72.0,
                    3 => 90.0,
                    _ => 120.0,
                }
            };
            let target_dt = Duration::from_secs_f64(1.0 / target_fps);
            let now = Instant::now();
            if now >= next_adaptive_tick {
                let ft_ms = (now.duration_since(last_present).as_secs_f64() * 1000.0).clamp(0.5, 40.0) as f32;
                if !static_throttle {
                    graph_ring.copy_within(1..64, 0);
                    graph_ring[63] = ft_ms;
                }

                let tick_dt_s = (ft_ms as f64 / 1000.0).clamp(0.001, 0.050);
                if ramp_dir > 0 && window_shown {
                    lag_ramp = (lag_ramp + tick_dt_s / 0.90).min(1.0);
                    if lag_ramp >= 1.0 { ramp_dir = 0; }
                } else if ramp_dir < 0 {
                    lag_ramp = (lag_ramp - tick_dt_s / 0.45).max(0.0);
                    if lag_ramp <= 0.0 {
                        active = false; ramp_dir = 0; lag_ramp = 1.0;
                        if !menu_open {
                            window_shown = false;
                            unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
                            logln!("[Ally FrameGen] Smooth ramp-out complete (active=false)");
                            continue;
                        }
                    }
                }

                let now_s = qpc_now_s();
                let eff_lag = lag_d_s * lag_ramp;
                let s_now = now_s - eff_lag;
                let n_slots = if use_two_slots { 2 } else { 1 };
                let mut alive: [bool; 2] = [false; 2];
                for idx in 0..n_slots {
                    let fs = flow_slots[idx];
                    if fs.valid && fs.gen == capture_gen {
                        let ok_a = ring_gen[fs.slot_a] == fs.gen && ring_id[fs.slot_a] == fs.id_a;
                        let ok_b = ring_gen[fs.slot_b] == fs.gen && ring_id[fs.slot_b] == fs.id_b;
                        if ok_a && ok_b { alive[idx] = true; }
                        else { flow_slots[idx].valid = false; mot_evictions += 1; }
                    }
                }

                let mut chosen: Option<usize> = None;
                for idx in 0..n_slots {
                    if alive[idx] && flow_slots[idx].qpc_a <= s_now && s_now < flow_slots[idx].qpc_b {
                        chosen = match chosen {
                            Some(prev) if flow_slots[prev].qpc_a > flow_slots[idx].qpc_a => Some(prev),
                            _ => Some(idx),
                        };
                    }
                }
                if chosen.is_none() {
                    let mut best_past: Option<usize> = None;
                    let mut best_earliest: Option<usize> = None;
                    for idx in 0..n_slots {
                        if !alive[idx] { continue; }
                        if flow_slots[idx].qpc_b <= s_now {
                            best_past = match best_past {
                                Some(p) if flow_slots[p].qpc_b >= flow_slots[idx].qpc_b => Some(p),
                                _ => Some(idx),
                            };
                        }
                        best_earliest = match best_earliest {
                            Some(p) if flow_slots[p].qpc_a <= flow_slots[idx].qpc_a => Some(p),
                            _ => Some(idx),
                        };
                    }
                    chosen = best_past.or(best_earliest);
                }

                let mut best_latest: Option<usize> = None;
                for idx in 0..n_slots {
                    if !alive[idx] { continue; }
                    best_latest = match best_latest {
                        Some(p) if flow_slots[p].qpc_b >= flow_slots[idx].qpc_b => Some(p),
                        _ => Some(idx),
                    };
                }

                let use_ex_bridge = ramp_dir != 0 && best_latest.map(|fi| s_now > flow_slots[fi].qpc_b).unwrap_or(false);

                let (disp_sa, disp_sb, disp_fslot, alpha, mode, p_now) = if use_ex_bridge {
                    if let Some(fi) = best_latest {
                        last_disp_flow_slot = fi;
                        let fs = flow_slots[fi];
                        let (base_slot, base_qpc) = if s_now >= fallback_qpc { (fallback_slot, fallback_qpc) } else { (fs.slot_b, fs.qpc_b) };
                        let elapsed = (s_now - base_qpc).max(0.0);
                        let beta = (elapsed / ema_dt_s.max(0.008)).clamp(0.0, 0.90) as f32;
                        let prev_sa = if fs.slot_a != base_slot { fs.slot_a } else { fs.slot_b };
                        if !active || is_idle_static || fs.scene_cut || beta <= 0.04 {
                            (prev_sa, base_slot, fi, 1.0, 1, base_qpc)
                        } else {
                            (prev_sa, base_slot, fi, beta, 3, base_qpc + elapsed)
                        }
                    } else {
                        (fallback_slot, fallback_slot, 0, 1.0, 1, fallback_qpc)
                    }
                } else if let Some(fi) = chosen {
                    last_disp_flow_slot = fi;
                    let fs = flow_slots[fi];
                    let span = (fs.qpc_b - fs.qpc_a).max(0.0);
                    let a = if span > 0.004 && span < 0.120 {
                        if s_now < fs.qpc_a { mot_early_clamps += 1; }
                        ((s_now - fs.qpc_a) / span).clamp(0.0, 1.0) as f32
                    } else { 1.0 };
                    let mut m = if !active || is_idle_static || fs.scene_cut || a >= 0.96 {
                        1
                    } else if a <= 0.04 {
                        2
                    } else {
                        0
                    };
                    let mut p = match m {
                        2 => fs.qpc_a,
                        1 => fs.qpc_b,
                        _ => fs.qpc_a + (a as f64) * span,
                    };
                    if ramp_dir == 0 && has_prev_p && p < prev_p_s - 0.0005 {
                        m = 1; p = fs.qpc_b;
                        (fs.slot_a, fs.slot_b, fi, 1.0, m, p)
                    } else {
                        (fs.slot_a, fs.slot_b, fi, a, m, p)
                    }
                } else {
                    has_prev_p = false;
                    (fallback_slot, fallback_slot, 0, 1.0, 1, fallback_qpc)
                };

                let cur_flags = (if active { 2 } else { 0 })
                    | (if show_graph { 8 } else { 0 })
                    | (if autostart_on { 16 } else { 0 });

                if active {
                    let true_age_ms = ((now_s - p_now) * 1000.0).max(0.0);
                    scene_age_sum += true_age_ms;
                    scene_age_cnt += 1;
                    if has_prev_p {
                        let dp = p_now - prev_p_s;
                        let ds = s_now - prev_s_s;
                        let err_ms = (dp - ds).abs() * 1000.0;
                        if mot_errs.len() < 512 { mot_errs.push(err_ms); }
                        if !is_idle_static && dp.abs() < 0.0005 { mot_repeats += 1; }
                    }
                    if use_ex_bridge { has_prev_p = false; }
                    else if chosen.is_some() { prev_p_s = p_now; prev_s_s = s_now; has_prev_p = true; }
                }

                unsafe {
                    let mut m_cb = D3D11_MAPPED_SUBRESOURCE::default();
                    ctx.Map(&cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m_cb))?;
                    *(m_cb.pData as *mut ParamsCB) = ParamsCB {
                        res: [width as f32, height as f32],
                        mode,
                        show_fps,
                        real_fps: disp_real_fps,
                        out_fps: disp_out_fps,
                        alpha,
                        mode_idx,
                        split_mode: if split_mode { 1 } else { 0 },
                        menu_open: if menu_open { 1 } else { 0 },
                        menu_sel,
                        flags: cur_flags,
                        ver: parse_app_version(APP_VERSION),
                        graph: graph_ring,
                    };
                    ctx.Unmap(&cb, 0);

                    ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                    ctx.VSSetShader(&vs, None);
                    ctx.PSSetSamplers(0, Some(&[Some(sampler.clone())]));
                    ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
                    ctx.PSSetShaderResources(0, Some(&null_srvs_8));
                    ctx.OMSetRenderTargets(Some(&[Some(rtv_back.clone())]), None);
                    ctx.RSSetViewports(Some(&[vp_full]));

                    if mode == 1 || mode == 2 || !active {
                        ctx.PSSetShader(&ps_copy, None);
                        ctx.PSSetShaderResources(0, Some(&[
                            Some(srv_ring[disp_sa].clone()),
                            Some(srv_ring[disp_sb].clone()),
                        ]));
                        ctx.Draw(3, 0);
                    } else if mode == 3 {
                        ctx.PSSetShader(&ps_extrap, None);
                        ctx.PSSetShaderResources(0, Some(&[
                            Some(srv_ring[disp_sa].clone()),
                            Some(srv_ring[disp_sb].clone()),
                            Some(srv_fl_a[disp_fslot].clone()),
                            None,
                            None,
                            Some(srv_d_ring[disp_sb].clone()),
                        ]));
                        ctx.Draw(3, 0);
                    } else {
                        // SINGLE-PASS 4-TAP CLAMP DUAL-LAYER COMPOSITE + 1:1 THIN HUD/CROSSHAIR LOCK
                        let t_g0 = Instant::now();
                        ctx.PSSetShader(&ps_dualpyr_4tap, None);
                        ctx.PSSetShaderResources(0, Some(&[
                            Some(srv_ring[disp_sa].clone()),
                            Some(srv_ring[disp_sb].clone()),
                            Some(srv_fl_a[disp_fslot].clone()),
                            Some(srv_fl_b[disp_fslot].clone()),
                            Some(srv_c_lg[disp_fslot].clone()),
                            Some(srv_d_ring[disp_sb].clone()),
                            Some(srv_d_ring[disp_sa].clone()),
                        ]));
                        ctx.Draw(3, 0);
                        gpu_ms_sum += t_g0.elapsed().as_secs_f64() * 1000.0;

                        if !dump_prefix.is_empty() && !dumped_frame {
                            interp_frames_seen += 1;
                            if interp_frames_seen >= 25 && alpha > 0.25 && alpha < 0.75 {
                                dumped_frame = true;
                                let dump_tex = |tex: &ID3D11Texture2D, path: &str| {
                                    let Ok(stg) = make_tex(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, 0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32) else { return };
                                    ctx.CopyResource(&stg, tex);
                                    let mut mp = D3D11_MAPPED_SUBRESOURCE::default();
                                    if ctx.Map(&stg, 0, D3D11_MAP_READ, 0, Some(&mut mp)).is_ok() {
                                        let mut buf = vec![0u8; (width * height * 4) as usize];
                                        let pitch = mp.RowPitch as usize;
                                        for y in 0..height as usize {
                                            std::ptr::copy_nonoverlapping(
                                                (mp.pData as *const u8).add(y * pitch),
                                                buf.as_mut_ptr().add(y * (width as usize) * 4),
                                                (width as usize) * 4,
                                            );
                                        }
                                        ctx.Unmap(&stg, 0);
                                        let _ = std::fs::write(path, &buf);
                                    }
                                };
                                let bb: ID3D11Texture2D = swap_chain.GetBuffer(0)?;
                                dump_tex(&t_ring[disp_sa], &format!("{dump_prefix}_a.bgra"));
                                dump_tex(&t_ring[disp_sb], &format!("{dump_prefix}_b.bgra"));
                                dump_tex(&bb, &format!("{dump_prefix}_mid.bgra"));
                                logln!("[DUMP] Saved live {width}x{height} interpolated frame (alpha={alpha:.3}) -> {dump_prefix}_*.bgra");
                            }
                        }
                    }

                    if window_mode && !selection.can_present(hwnd) {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        window_shown = false;
                        continue;
                    }
                    swap_chain.Present(0, present_flags).ok()?;
                    if !window_shown && !watchdog_hidden && (active || menu_open) {
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        let _ = SetWindowPos(hwnd, HWND_TOPMOST, overlay_x, overlay_y, width as i32, height as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                        window_shown = true;
                    }
                }
                last_present = Instant::now();
                out_frames += 1;
                fps_win_out += 1;

                next_adaptive_tick += target_dt;
                if now.saturating_duration_since(next_adaptive_tick) > target_dt * 2 {
                    next_adaptive_tick = now + target_dt;
                }

                if lat_log_t.elapsed() >= Duration::from_secs(2) && scene_age_cnt > 0 {
                    let avg_age = scene_age_sum / scene_age_cnt as f64;
                    let avg_tot = if npu_win_cnt > 0 { npu_win_sum / npu_win_cnt as f64 } else { 0.0 };
                    let avg_npu = if npu_win_cnt > 0 { npu_only_win_sum / npu_win_cnt as f64 } else { 0.0 };
                    let avg_cpu = if npu_win_cnt > 0 { cpu_glue_win_sum / npu_win_cnt as f64 } else { 0.0 };
                    let avg_recv_w = if npu_win_cnt > 0 { recv_wait_sum / npu_win_cnt as f64 } else { 0.0 };
                    let avg_stage_w = if stage_wait_cnt > 0 { stage_wait_sum / stage_wait_cnt as f64 } else { 0.0 };
                    mot_errs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let p95_err = if !mot_errs.is_empty() { mot_errs[(mot_errs.len() * 95 / 100).min(mot_errs.len() - 1)] } else { 0.0 };
                    logln!(
                        "[LAT] DualPyr-v4-Fast(3-call 4-tap) real={disp_real_fps} out={disp_out_fps} age={avg_age:.1}ms flow={avg_tot:.2}ms (npu={avg_npu:.2}+cpu={avg_cpu:.2}) recv={avg_recv_w:.2}ms stage={avg_stage_w:.2}ms | mot_p95={p95_err:.2}ms rep={mot_repeats}/{scene_age_cnt} early={mot_early_clamps} evict={mot_evictions}"
                    );
                    lat_log_t = Instant::now();
                    scene_age_sum = 0.0; scene_age_cnt = 0;
                    npu_win_sum = 0.0; npu_only_win_sum = 0.0; cpu_glue_win_sum = 0.0; npu_win_cnt = 0;
                    recv_wait_sum = 0.0; stage_wait_sum = 0.0; stage_wait_cnt = 0;
                    mot_errs.clear(); mot_repeats = 0; mot_early_clamps = 0; mot_evictions = 0;
                }
            } else {
                let rem = next_adaptive_tick.saturating_duration_since(now);
                let waiting_stage = pipeline_mode == 2 && (stage_pending[0] || stage_pending[1]) && !in_flight;
                let cap_sleep = if waiting_stage {
                    rem.saturating_sub(Duration::from_micros(300)).min(Duration::from_millis(2))
                } else if static_throttle {
                    rem.saturating_sub(Duration::from_micros(300)).min(Duration::from_millis(4))
                } else {
                    rem.saturating_sub(Duration::from_micros(300))
                };
                if rem > Duration::from_micros(600) {
                    sleep_hr(cap_sleep, pipeline_mode >= 1 && in_flight);
                } else {
                    std::hint::spin_loop();
                }
            }
        } else if !acquired {
            sleep_hr(Duration::from_millis(2), pipeline_mode >= 1 && in_flight);
        }
    }



    let total_s = t_start.elapsed().as_secs_f64();
    let avg_npu = if npu_runs > 0 { npu_ms_sum / npu_runs as f64 } else { 0.0 };
    let avg_gpu = if out_frames > 0 { gpu_ms_sum / out_frames as f64 } else { 0.0 };
    let json = format!(
        "{{\"ok\":true,\"engine\":\"dualpyr_v4_fast_4tap\",\"duration_s\":{:.2},\"resolution\":[{},{}],\"real_captured_fps\":{:.1},\"output_displayed_fps\":{:.1},\"avg_flow_ms\":{:.2},\"avg_gpu_submit_ms\":{:.2}}}",
        total_s, width, height, real_frames as f64 / total_s, out_frames as f64 / total_s, avg_npu, avg_gpu
    );
    logln!("RUST_NPU_STATS: {json}");
    if !stats_out.is_empty() {
        let _ = std::fs::write(&stats_out, &json);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_cb_is_16_byte_aligned() {
        assert_eq!(std::mem::size_of::<ParamsCB>() % 16, 0);
        assert_eq!(std::mem::size_of::<ParamsCB>(), 320);
    }

    #[test]
    fn all_dualpyr_hlsl_shaders_compile_cleanly() {
        let entries: [(&str, PCSTR, PCSTR); 5] = [
            ("vs_main", s!("vs_main"), s!("vs_5_0")),
            ("ps_downscale", s!("ps_downscale"), s!("ps_5_0")),
            ("ps_copy", s!("ps_copy"), s!("ps_5_0")),
            ("ps_extrap", s!("ps_extrap"), s!("ps_5_0")),
            ("ps_dualpyr_4tap", s!("ps_dualpyr_4tap"), s!("ps_5_0")),
        ];
        for (name, entry, target) in entries {
            let bc = compile_shader(entry, target);
            assert!(bc.len() > 64, "Shader {name} bytecode unexpectedly small");
        }
    }

    #[test]
    fn static_idle_ignores_isolated_desktop_pulses_but_wakes_on_real_motion() {
        let mut score: u8 = 0;
        // Repeated 3-frame DWM/MPO taskbar flickers (0.0027 SAD) separated by 10 static frames never reach 8!
        for _ in 0..5 {
            for _ in 0..3 {
                update_idle_motion_score(&mut score, false, 0.0027);
                assert!(score < 8, "3-frame DWM flicker must not break idle (score={score})");
            }
            for _ in 0..10 {
                update_idle_motion_score(&mut score, true, 0.0);
            }
            assert_eq!(score, 0);
        }
        // Sustained slow micro-motion (4 consecutive frames) reaches 8 -> wakes up!
        for _ in 0..4 {
            update_idle_motion_score(&mut score, false, 0.003);
        }
        assert_eq!(score, 8);
        // Alternating 50% duty-cycle game motion (M, S, M, S...) climbs to 8 and stays awake!
        score = 0;
        for _ in 0..8 {
            update_idle_motion_score(&mut score, false, 0.003);
            update_idle_motion_score(&mut score, true, 0.0);
        }
        assert!(score >= 7);
        update_idle_motion_score(&mut score, false, 0.003);
        assert_eq!(score, 8);
        // Large real change (>= 0.015 SAD) wakes on frame 1!
        score = 0;
        update_idle_motion_score(&mut score, false, 0.018);
        assert_eq!(score, 8);
    }

    #[test]
    fn parse_app_version_handles_semver_and_prerelease() {
        assert_eq!(parse_app_version("0.5.0"), [0, 5, 0, 0]);
        assert_eq!(parse_app_version("1.12.3-rc.1"), [1, 12, 3, 0]);
        assert_eq!(parse_app_version(APP_VERSION), [0, 5, 0, 0]);
    }

    #[test]
    fn parse_profiles_handles_all_modes_and_ignores_legacy_fields() {
        let ini = "
# comment
[GameA.exe]
mode_idx=6
cas_sharp=1
show_graph=0
show_fps=1
use_b1=1

[GameB.exe]
mode_idx=99
show_graph=1
show_fps=0
";
        let p = parse_profiles_str(ini);
        assert_eq!(p.len(), 2);
        let a = p.get("gamea.exe").unwrap();
        assert_eq!(a.mode_idx, 6);
        assert!(!a.show_graph);
        assert_eq!(a.show_fps, 1);

        let b = p.get("gameb.exe").unwrap();
        assert_eq!(b.mode_idx, 6);
        assert!(b.show_graph);
        assert_eq!(b.show_fps, 0);
    }

    #[test]
    fn mode_menu_order_covers_all_seven_modes_uniquely() {
        const ORDER: [i32; 7] = [0, 1, 5, 6, 2, 3, 4];
        let mut sorted = ORDER.to_vec();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn vitis_ep_pkg_name_matches_winml_and_windowsworkload() {
        assert!(is_vitis_ep_pkg_name("Microsoft.WinML.AMD.NPU.EP.Framework.2_2.1000.81.0_x64__8wekyb3d8bbwe"));
        assert!(is_vitis_ep_pkg_name("WindowsWorkload.EP.AMD.VitisAI.Framework.1.8_1.8.80.0_x64__8wekyb3d8bbwe"));
        assert!(is_vitis_ep_pkg_name("WindowsWorkload.EP.AMD.VitisAI.1.8_1.8.58.0_x64__8wekyb3d8bbwe"));
        assert!(!is_vitis_ep_pkg_name("Microsoft.WindowsStore_22401.1401.0.0_x64__8wekyb3d8bbwe"));
    }
}
