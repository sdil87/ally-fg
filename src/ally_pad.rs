// Background HID input for the built-in RC73XA gamepad only.
// Window procedure and frame loop both run on the UI thread.
use std::{cell::RefCell, mem::size_of};
use windows::Win32::{
    Foundation::{HWND, LPARAM},
    UI::Input::{XboxController::*, *},
};

#[link(name = "hid")]
extern "system" {
    fn HidP_GetUsages(
        kind: i32,
        page: u16,
        link: u16,
        usages: *mut u16,
        count: *mut u32,
        descriptor: *const usize,
        report: *const u8,
        len: u32,
    ) -> i32;
    fn HidP_GetUsageValue(
        kind: i32,
        page: u16,
        link: u16,
        usage: u16,
        value: *mut u32,
        descriptor: *const usize,
        report: *const u8,
        len: u32,
    ) -> i32;
}
const SUCCESS: i32 = 0x110000;
#[derive(Default)]
struct Pad {
    handle: usize,
    descriptor: Vec<usize>,
    buttons: u16,
}
thread_local! {static PAD:RefCell<Pad>=RefCell::new(Pad::default());}

pub fn register(hwnd: HWND) {
    let devices = [RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 5,
        dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
        hwndTarget: hwnd,
    }];
    let result = unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32) };
    if let Err(err) = result {
        eprintln!("Raw Input unavailable, continuing with XInput: {err}");
    }
}
pub fn reset() {
    PAD.with(|p| *p.borrow_mut() = Pad::default());
}
pub fn buttons() -> Option<u16> {
    let mut state = XINPUT_STATE::default();
    let connected = unsafe { XInputGetState(0, &mut state) } == 0;
    let raw = PAD.with(|p| p.borrow().buttons);
    if !connected && raw == 0 {
        return None;
    }
    Some(select_buttons(state.Gamepad.wButtons.0, raw))
}

// Never combine half a shortcut from each controller.
fn select_buttons(xinput: u16, raw: u16) -> u16 {
    if raw & XINPUT_GAMEPAD_BACK.0 != 0 || xinput == 0 {
        raw
    } else {
        xinput
    }
}

// RC73XA HID button usages and eight-way hat to XInput button bits.
fn decode(usages: &[u16], hat: u32) -> u16 {
    let mut bits = match hat {
        1 => 1,
        2 => 9,
        3 => 8,
        4 => 10,
        5 => 2,
        6 => 6,
        7 => 4,
        8 => 5,
        _ => 0,
    };
    for usage in usages {
        bits |= match usage {
            1 => 0x1000,
            2 => 0x2000,
            7 => XINPUT_GAMEPAD_BACK.0,
            8 => XINPUT_GAMEPAD_START.0,
            10 => XINPUT_GAMEPAD_RIGHT_THUMB.0,
            _ => 0,
        };
    }
    bits
}

pub unsafe fn input(lp: LPARAM) {
    // Aligned storage. RAWINPUTHEADER is followed by the two RAWHID length fields.
    let mut buf = [0usize; 512];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let header = size_of::<RAWINPUTHEADER>() as u32;
    let n = GetRawInputData(
        HRAWINPUT(lp.0 as _),
        RID_INPUT,
        Some(buf.as_mut_ptr().cast()),
        &mut size,
        header,
    );
    if n < header + 8 || n > size || n as usize > std::mem::size_of_val(&buf) {
        return;
    }
    let h = &*buf.as_ptr().cast::<RAWINPUTHEADER>();
    if h.dwType != RIM_TYPEHID.0 {
        return;
    }
    let bytes = std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n as usize);
    let data = &bytes[header as usize..];
    let len = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
    let count = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    if len == 0 || count == 0 || count > (data.len() - 8) / len {
        return;
    }
    PAD.with(|cell| {
        let mut pad = cell.borrow_mut();
        if pad.handle != h.hDevice.0 as usize {
            let mut info = RID_DEVICE_INFO::default();
            let mut sz = size_of::<RID_DEVICE_INFO>() as u32;
            info.cbSize = sz;
            if GetRawInputDeviceInfoW(
                h.hDevice,
                RIDI_DEVICEINFO,
                Some((&mut info as *mut RID_DEVICE_INFO).cast()),
                &mut sz,
            ) == u32::MAX
            {
                return;
            }
            let hid = info.Anonymous.hid;
            if (hid.dwVendorId, hid.dwProductId) != (0x0b05, 0x1b4c) {
                return;
            }
            sz = 0;
            GetRawInputDeviceInfoW(h.hDevice, RIDI_PREPARSEDDATA, None, &mut sz);
            if sz == 0 || sz > 65536 {
                return;
            }
            let mut desc = vec![0usize; (sz as usize).div_ceil(size_of::<usize>())];
            let expected = sz;
            if GetRawInputDeviceInfoW(
                h.hDevice,
                RIDI_PREPARSEDDATA,
                Some(desc.as_mut_ptr().cast()),
                &mut sz,
            ) != expected
            {
                return;
            }
            *pad = Pad {
                handle: h.hDevice.0 as usize,
                descriptor: desc,
                buttons: 0,
            };
        }
        for report in data[8..].chunks_exact(len).take(count) {
            let mut u = [0u16; 64];
            let mut used = u.len() as u32;
            let ptr = pad.descriptor.as_ptr();
            if HidP_GetUsages(
                0,
                9,
                0,
                u.as_mut_ptr(),
                &mut used,
                ptr,
                report.as_ptr(),
                len as u32,
            ) != SUCCESS
            {
                continue;
            }
            let mut hat = 0;
            if HidP_GetUsageValue(0, 1, 0, 0x39, &mut hat, ptr, report.as_ptr(), len as u32)
                != SUCCESS
            {
                hat = 0;
            }
            pad.buttons = decode(&u[..used as usize], hat);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rc73xa_shortcuts_and_release() {
        assert_eq!(select_buttons(0, decode(&[7, 8], 0)), 0x30);
        assert_eq!(select_buttons(0, decode(&[7, 10], 0)), 0xa0);
        assert_eq!(decode(&[], 0), 0);
    }
    #[test]
    fn avoid_cross_device_shortcuts() {
        assert_eq!(select_buttons(0x10, 0x20), 0x20);
        assert_eq!(select_buttons(0xa0, 0), 0xa0);
    }
}
