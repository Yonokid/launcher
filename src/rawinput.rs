#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::{
    Win32::{
        Devices::HumanInterfaceDevice::{
            DI8DEVCLASS_GAMECTRL, DIDEVICEINSTANCEW, DIEDFL_ATTACHEDONLY, DIENUM_CONTINUE,
            DIRECTINPUT_VERSION, DirectInput8Create, HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_VALUE_CAPS,
            HidP_GetButtonCaps, HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages,
            HidP_GetValueCaps, HidP_Input, IDirectInput8W, PHIDP_PREPARSED_DATA,
        },
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::Input::{
            GetRawInputData, GetRawInputDeviceInfoW, RAWINPUT,
            RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK,
            RIDI_PREPARSEDDATA, RegisterRawInputDevices,
        },
        UI::Input::XboxController::{
            XInputGetCapabilities, XInputGetState, XINPUT_CAPABILITIES, XINPUT_FLAG_GAMEPAD,
            XINPUT_STATE, XUSER_MAX_COUNT,
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, MSG, PEEK_MESSAGE_REMOVE_TYPE,
            PeekMessageW, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
            WM_INPUT, WNDCLASSW,
        },
    },
    core::{w, BOOL, Interface},
};

use rust_i18n::t;

const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_JOYSTICK: u16 = 0x04;
const HID_USAGE_GAMEPAD: u16 = 0x05;
const HID_USAGE_PAGE_BUTTON: u16 = 0x09;

const HID_USAGE_HAT: u16 = 0x39;

pub const DPAD_UP: u32 = 1;
pub const DPAD_RIGHT: u32 = 2;
pub const DPAD_DOWN: u32 = 3;
pub const DPAD_LEFT: u32 = 4;

fn hat_to_dpad(v: u32) -> Option<u32> {
    match v {
        0 => Some(DPAD_UP),
        2 => Some(DPAD_RIGHT),
        4 => Some(DPAD_DOWN),
        6 => Some(DPAD_LEFT),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct GameDevice {

    pub path: String,

    pub label: String,

    pub name: String,
}

static LAST_REPORT: OnceLock<Mutex<String>> = OnceLock::new();

pub fn device_diagnostics_text() -> String {
    LAST_REPORT
        .get()
        .and_then(|m| m.lock().ok().map(|g| g.clone()))
        .unwrap_or_default()
}

fn set_diagnostics(text: String) {
    let m = LAST_REPORT.get_or_init(|| Mutex::new(String::new()));
    if let Ok(mut g) = m.lock() {
        *g = text;
    }
}

#[derive(Clone, Debug)]
pub struct CapturedButton {

    pub button: u32,

    pub is_dpad: bool,
}

#[derive(Clone, Debug)]
pub struct CapturedAxis {
    /// The HID usage's name (X, Y, …, Slider, Dial, Wheel).
    pub name: String,
    /// The axis DirectInput makes of it, by the name KittenTools reads it by (X, Y, Z, RX,
    /// RY, RZ, U, V); `None` when DirectInput puts it in none of those eight.
    pub dinput: Option<&'static str>,
}

/// The axes of `DIJOYSTATE2` KittenTools reads, by its names for them (`idas_di.c`): the six
/// fixed axes, then the two sliders.
pub const DINPUT_AXES: [&str; 8] = ["X", "Y", "Z", "RX", "RY", "RZ", "U", "V"];

const HID_USAGE_PAGE_SIMULATION: u16 = 0x02;

/// The DirectInput axis of each value of a device, given as `(usage page, first usage, last
/// usage)` in the order `HidP_GetValueCaps` lists them; the result names each value's first
/// usage.
///
/// This is Windows' rule as Wine's DirectInput reproduces it (`dlls/dinput/joystick_hid.c`):
/// X to Rz, and the simulation controls that stand for them, keep their own axis; a second
/// value for an axis already taken, Slider, Dial and every other value go to the sliders, in
/// the order of the list. The hat switch is a POV, not an axis.
fn dinput_axis_names(values: &[(u16, u16, u16)]) -> Vec<Option<&'static str>> {
    let mut taken = [false; 6];
    let mut sliders = 0;
    let mut names = Vec::with_capacity(values.len());
    for &(page, first, last) in values {
        let mut first_name = None;
        for usage in first..=last {
            // The axis the usage stands for: 0 to 5 are X to Rz.
            let fixed = match (page, usage) {
                (HID_USAGE_PAGE_GENERIC, HID_USAGE_HAT) => continue,
                (HID_USAGE_PAGE_GENERIC, 0x30..=0x35) => Some((usage - 0x30) as usize),
                (HID_USAGE_PAGE_SIMULATION, 0xC8) => Some(0), // steering
                (HID_USAGE_PAGE_SIMULATION, 0xC4) => Some(1), // accelerator
                (HID_USAGE_PAGE_GENERIC, 0x38) | (HID_USAGE_PAGE_SIMULATION, 0xBB) => Some(2), // wheel, throttle
                (HID_USAGE_PAGE_SIMULATION, 0xBA | 0xC5) => Some(5), // rudder, brake
                _ => None,
            };
            // Its place in DIJOYSTATE2's axes: its own, or else the next slider (6, 7, …).
            let instance = match fixed {
                Some(axis) if !taken[axis] => {
                    taken[axis] = true;
                    axis
                }
                _ => {
                    sliders += 1;
                    5 + sliders
                }
            };
            if usage == first {
                first_name = DINPUT_AXES.get(instance).copied();
            }
        }
        names.push(first_name);
    }
    names
}

/// The usages a value capability covers, from its first to its last.
fn usage_range(cap: &HIDP_VALUE_CAPS) -> (u16, u16) {
    // SAFETY: `IsRange` tells which member of the union the HID parser filled in.
    unsafe {
        if cap.IsRange {
            (cap.Anonymous.Range.UsageMin, cap.Anonymous.Range.UsageMax)
        } else {
            let usage = cap.Anonymous.NotRange.Usage;
            (usage, usage)
        }
    }
}

static CAPTURE_SLOT: OnceLock<Mutex<Option<CapturedButton>>> = OnceLock::new();
static PREV_STATE: OnceLock<Mutex<HashMap<isize, Vec<u16>>>> = OnceLock::new();

static HAT_STATE: OnceLock<Mutex<HashMap<isize, u32>>> = OnceLock::new();
static AXIS_SLOT: OnceLock<Mutex<Option<CapturedAxis>>> = OnceLock::new();

static AXIS_STATE: OnceLock<Mutex<HashMap<isize, Vec<i32>>>> = OnceLock::new();
static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();

fn capture_slot() -> &'static Mutex<Option<CapturedButton>> {
    CAPTURE_SLOT.get_or_init(|| Mutex::new(None))
}

fn prev_state() -> &'static Mutex<HashMap<isize, Vec<u16>>> {
    PREV_STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hat_state() -> &'static Mutex<HashMap<isize, u32>> {
    HAT_STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn axis_slot() -> &'static Mutex<Option<CapturedAxis>> {
    AXIS_SLOT.get_or_init(|| Mutex::new(None))
}

fn axis_state() -> &'static Mutex<HashMap<isize, Vec<i32>>> {
    AXIS_STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn axis_usage_name(usage: u16) -> String {
    let s = match usage {
        0x30 => "X",
        0x31 => "Y",
        0x32 => "Z",
        0x33 => "RX",
        0x34 => "RY",
        0x35 => "RZ",
        0x36 => "Slider",
        0x37 => "Dial",
        0x38 => "Wheel",
        _ => return format!("Axis{:03X}", usage),
    };
    s.to_string()
}

fn axis_threshold(cap: &HIDP_VALUE_CAPS) -> i32 {
    let range = (cap.LogicalMax as i64 - cap.LogicalMin as i64).unsigned_abs() as i32;
    if range <= 0 {
        256
    } else {
        (range / 32).max(16)
    }
}

pub fn list_input_devices(kind: Option<&str>) -> Vec<GameDevice> {
    match kind {
        Some(k) if k.eq_ignore_ascii_case("xinput") => list_xinput_devices(),
        Some(_) => list_dinput_devices(),
        None => Vec::new(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DinputInstance {
    pub id: String,
    pub product: String,
    pub instance: String,
}

pub fn list_dinput_devices() -> Vec<GameDevice> {
    unsafe { list_dinput_devices_impl() }
}

unsafe fn list_dinput_devices_impl() -> Vec<GameDevice> {
    let mut instances: Vec<DinputInstance> = Vec::new();
    let hinstance = match GetModuleHandleW(None).ok() {
        Some(h) => h,
        None => return Vec::new(),
    };
    let mut raw: *mut c_void = std::ptr::null_mut();
    if DirectInput8Create(hinstance.into(), DIRECTINPUT_VERSION, &IDirectInput8W::IID, &mut raw, None).is_err()
        || raw.is_null()
    {
        return Vec::new();
    }
    let api = IDirectInput8W::from_raw(raw);
    let _ = api.EnumDevices(
        DI8DEVCLASS_GAMECTRL,
        Some(dinput_enum_callback),
        (&mut instances as *mut Vec<DinputInstance>).cast(),
        DIEDFL_ATTACHEDONLY,
    );
    drop(api);
    set_diagnostics(dinput_diagnostics(&instances));
    dinput_devices(&instances)
}

unsafe extern "system" fn dinput_enum_callback(instance: *mut DIDEVICEINSTANCEW, context: *mut c_void) -> BOOL {
    let Some(instance) = instance.as_ref() else {
        return BOOL(DIENUM_CONTINUE as i32);
    };
    let instances = &mut *context.cast::<Vec<DinputInstance>>();
    instances.push(DinputInstance {
        id: format!("{:?}", instance.guidInstance),
        product: dinput_string(&instance.tszProductName),
        instance: dinput_string(&instance.tszInstanceName),
    });
    BOOL(DIENUM_CONTINUE as i32)
}

fn dinput_string(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
        .trim_matches(|c: char| c.is_whitespace() || c.is_control())
        .to_string()
}

fn dinput_devices(instances: &[DinputInstance]) -> Vec<GameDevice> {
    instances
        .iter()
        .filter(|i| !i.product.is_empty())
        .map(|i| GameDevice {
            path: i.id.clone(),
            label: if i.instance.is_empty() { i.product.clone() } else { i.instance.clone() },
            name: i.product.clone(),
        })
        .collect()
}

fn dinput_diagnostics(instances: &[DinputInstance]) -> String {
    let mut report = format!("{}\n", t!("rawinput.dinput_diagnostics_title"));
    for i in instances {
        let name = if i.product.is_empty() {
            t!("rawinput.dinput_diagnostics_skipped").to_string()
        } else {
            i.product.clone()
        };
        let line = t!("rawinput.dinput_diagnostics_device", id = i.id, instance = i.instance, name = name);
        report.push_str(&format!("  {line}\n"));
    }
    report
}

fn list_xinput_devices() -> Vec<GameDevice> {
    let mut devices = Vec::new();
    for index in 0..XUSER_MAX_COUNT {
        let mut caps: XINPUT_CAPABILITIES = unsafe { std::mem::zeroed() };

        if unsafe { XInputGetCapabilities(index, XINPUT_FLAG_GAMEPAD, &mut caps) } != 0 {
            continue;
        }
        let label = t!("rawinput.gamepad", value = index + 1).to_string();
        devices.push(GameDevice {
            path: index.to_string(),

            name: label.clone(),
            label,
        });
    }
    devices
}

#[derive(Clone, Debug)]
pub struct CapturedXiButton {

    pub name: String,
}

fn xi_button_name(mask: u16) -> Option<&'static str> {
    const DPAD_UP: u16 = 0x0001;
    const DPAD_DOWN: u16 = 0x0002;
    const DPAD_LEFT: u16 = 0x0004;
    const DPAD_RIGHT: u16 = 0x0008;
    const START: u16 = 0x0010;
    const BACK: u16 = 0x0020;
    const LEFT_THUMB: u16 = 0x0040;
    const RIGHT_THUMB: u16 = 0x0080;
    const LEFT_SHOULDER: u16 = 0x0100;
    const RIGHT_SHOULDER: u16 = 0x0200;
    const A: u16 = 0x1000;
    const B: u16 = 0x2000;
    const X: u16 = 0x4000;
    const Y: u16 = 0x8000;
    Some(match mask {
        DPAD_UP => "DPAD_UP",
        DPAD_DOWN => "DPAD_DOWN",
        DPAD_LEFT => "DPAD_LEFT",
        DPAD_RIGHT => "DPAD_RIGHT",
        START => "START",
        BACK => "BACK",
        LEFT_THUMB => "LTHUMB",
        RIGHT_THUMB => "RTHUMB",
        LEFT_SHOULDER => "LB",
        RIGHT_SHOULDER => "RB",
        A => "A",
        B => "B",
        X => "X",
        Y => "Y",
        _ => return None,
    })
}

pub fn capture_xi_button(pad_index: u32, timeout_ms: u32) -> Option<CapturedXiButton> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut prev_buttons: u16 = 0;
    let mut prev_lt = false;
    let mut prev_rt = false;
    loop {
        let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };

        if unsafe { XInputGetState(pad_index, &mut state) } == 0 {

            let w = state.Gamepad.wButtons.0;
            let newly = w & !prev_buttons;
            if newly != 0 {

                for bit in 0..16u32 {
                    let m = 1u16 << bit;
                    if newly & m != 0 {
                        if let Some(name) = xi_button_name(m) {
                            return Some(CapturedXiButton { name: name.to_string() });
                        }
                    }
                }
            }
            prev_buttons = w;
            let lt = state.Gamepad.bLeftTrigger > 0;
            let rt = state.Gamepad.bRightTrigger > 0;
            if lt && !prev_lt {
                return Some(CapturedXiButton {
                    name: "LT".to_string(),
                });
            }
            if rt && !prev_rt {
                return Some(CapturedXiButton {
                    name: "RT".to_string(),
                });
            }
            prev_lt = lt;
            prev_rt = rt;
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

enum CaptureKind {
    Button,
    Axis,
}

pub fn capture_button(timeout_ms: u32) -> Option<CapturedButton> {
    if unsafe { capture_impl(Duration::from_millis(timeout_ms as u64), CaptureKind::Button) } {
        capture_slot().lock().unwrap().take()
    } else {
        None
    }
}

pub fn capture_axis(timeout_ms: u32) -> Option<CapturedAxis> {
    if unsafe { capture_impl(Duration::from_millis(timeout_ms as u64), CaptureKind::Axis) } {
        axis_slot().lock().unwrap().take()
    } else {
        None
    }
}

unsafe fn capture_impl(timeout: Duration, kind: CaptureKind) -> bool {
    *capture_slot().lock().unwrap() = None;
    *axis_slot().lock().unwrap() = None;
    prev_state().lock().unwrap().clear();
    hat_state().lock().unwrap().clear();
    axis_state().lock().unwrap().clear();

    let hinstance = match GetModuleHandleW(None).ok() {
        Some(h) => h,
        None => return false,
    };

    if CLASS_REGISTERED.set(()).is_ok() {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(capture_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: w!("DnetRawInputCapture"),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }

    let hwnd = match CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("DnetRawInputCapture"),
        w!("Dnet input capture"),
        WINDOW_STYLE(0),
        0,
        0,
        0,
        0,
        None,
        None,
        Some(hinstance.into()),
        None,
    )
    .ok()
    {
        Some(h) => h,
        None => return false,
    };

    let devices = [
        RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_JOYSTICK,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        },
        RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GAMEPAD,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        },
    ];

    if RegisterRawInputDevices(&devices, std::mem::size_of::<RAWINPUTDEVICE>() as u32).is_err() {
        return false;
    }

    let deadline = Instant::now() + timeout;
    let mut msg = MSG::default();
    loop {

        while PeekMessageW(
            &mut msg,
            Some(hwnd),
            0,
            0,
            PEEK_MESSAGE_REMOVE_TYPE(1),
        )
        .as_bool()
        {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let filled = match kind {
            CaptureKind::Button => capture_slot().lock().unwrap().is_some(),
            CaptureKind::Axis => axis_slot().lock().unwrap().is_some(),
        };
        if filled {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

unsafe extern "system" fn capture_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        handle_raw_input(lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn handle_raw_input(lparam: LPARAM) {
    let hraw = windows::Win32::UI::Input::HRAWINPUT(lparam.0 as *mut _);
    let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0u32;
    if GetRawInputData(hraw, RID_INPUT, None, &mut size, header_size) == u32::MAX || size == 0 {
        return;
    }
    let mut buf = vec![0u8; size as usize];
    if GetRawInputData(
        hraw,
        RID_INPUT,
        Some(buf.as_mut_ptr() as *mut _),
        &mut size,
        header_size,
    ) == u32::MAX
    {
        return;
    }
    let raw = &*(buf.as_ptr() as *const RAWINPUT);
    if raw.data.hid.dwCount == 0 {
        return;
    }
    let hdevice = raw.header.hDevice;

    let report_len = raw.data.hid.dwSizeHid as usize;
    let report_off = std::mem::offset_of!(RAWINPUT, data) + 8;

    let mut psize = 0u32;
    if GetRawInputDeviceInfoW(Some(hdevice), RIDI_PREPARSEDDATA, None, &mut psize) == u32::MAX
        || psize == 0
    {
        return;
    }
    let mut pbuf = vec![0u8; psize as usize];
    if GetRawInputDeviceInfoW(
        Some(hdevice),
        RIDI_PREPARSEDDATA,
        Some(pbuf.as_mut_ptr() as *mut _),
        &mut psize,
    ) == u32::MAX
    {
        return;
    }
    let preparsed = PHIDP_PREPARSED_DATA(pbuf.as_mut_ptr() as isize);

    let mut caps: HIDP_CAPS = std::mem::zeroed();
    if HidP_GetCaps(preparsed, &mut caps).is_err() {
        return;
    }
    let mut bcaps =
        vec![std::mem::zeroed::<HIDP_BUTTON_CAPS>(); caps.NumberInputButtonCaps as usize];
    let mut bcount = caps.NumberInputButtonCaps;
    if bcount > 0 && HidP_GetButtonCaps(HidP_Input, bcaps.as_mut_ptr(), &mut bcount, preparsed).is_err() {
        return;
    }

    let report_end = report_off + report_len;
    if report_end > buf.len() {
        return;
    }
    let report = &mut buf[report_off..report_end];

    let mut usages: Vec<u16> = Vec::new();
    for cap in bcaps.iter() {
        if cap.UsagePage != HID_USAGE_PAGE_BUTTON {
            continue;
        }
        let mut list = vec![0u16; 128];
        let mut ulen = list.len() as u32;
        if HidP_GetUsages(
            HidP_Input,
            HID_USAGE_PAGE_BUTTON,
            Some(cap.LinkCollection),
            list.as_mut_ptr(),
            &mut ulen,
            preparsed,
            report,
        )
        .is_err()
        {
            continue;
        }
        list.truncate(ulen as usize);
        for u in list {
            if !usages.contains(&u) {
                usages.push(u);
            }
        }
    }

    let key = hdevice.0 as isize;
    let newly = {
        let mut prev = prev_state().lock().unwrap();
        let old = prev.entry(key).or_default();
        let newly: Vec<u16> = usages
            .iter()
            .filter(|u| !old.contains(u))
            .copied()
            .collect();
        *old = usages;
        newly
    };
    if !newly.is_empty() {
        let mut slot = capture_slot().lock().unwrap();
        if slot.is_none() {
            *slot = Some(CapturedButton {
                button: newly[0] as u32,
                is_dpad: false,
            });
        }
    }

    let mut vcaps = vec![std::mem::zeroed::<HIDP_VALUE_CAPS>(); caps.NumberInputValueCaps as usize];
    let mut vcount = caps.NumberInputValueCaps;
    if HidP_GetValueCaps(HidP_Input, vcaps.as_mut_ptr(), &mut vcount, preparsed).is_err() {
        return;
    }
    let vcaps = &vcaps[..vcount as usize];

    let mut hat: Option<u32> = None;
    for cap in vcaps.iter() {
        if cap.UsagePage != HID_USAGE_PAGE_GENERIC {
            continue;
        }
        let (min, max) = usage_range(cap);
        if !(min..=max).contains(&HID_USAGE_HAT) {
            continue;
        }
        let mut value: u32 = 0;
        if HidP_GetUsageValue(
            HidP_Input,
            HID_USAGE_PAGE_GENERIC,
            Some(cap.LinkCollection),
            HID_USAGE_HAT,
            &mut value,
            preparsed,
            report,
        )
        .is_ok()
        {
            hat = Some(value);
            break;
        }
    }
    if let Some(v) = hat {

        let changed = hat_state().lock().unwrap().insert(key, v) != Some(v);
        if let Some(dir) = hat_to_dpad(v) {
            if changed {
                let mut slot = capture_slot().lock().unwrap();
                if slot.is_none() {
                    *slot = Some(CapturedButton {
                        button: dir,
                        is_dpad: true,
                    });
                }
            }
        }
    }

    let mut axis_prev = axis_state().lock().unwrap();
    let axis_vec = axis_prev.entry(key).or_default();
    let values: Vec<(u16, u16, u16)> = vcaps
        .iter()
        .map(|cap| {
            let (min, max) = usage_range(cap);
            (cap.UsagePage, min, max)
        })
        .collect();
    let dinput_names = dinput_axis_names(&values);

    let mut axis_index: u32 = 0;
    for (cap_index, cap) in vcaps.iter().enumerate() {
        let (page, min, max) = values[cap_index];
        if page != HID_USAGE_PAGE_GENERIC {
            continue;
        }
        if (min..=max).contains(&HID_USAGE_HAT) {

            continue;
        }
        let usage = min;
        let idx = axis_index as usize;
        axis_index += 1;
        let mut value: u32 = 0;
        if HidP_GetUsageValue(
            HidP_Input,
            HID_USAGE_PAGE_GENERIC,
            Some(cap.LinkCollection),
            usage,
            &mut value,
            preparsed,
            report,
        )
        .is_err()
        {
            continue;
        }
        let v = value as i32;
        let threshold = axis_threshold(cap);

        let moved = match axis_vec.get(idx).copied() {
            Some(p) => (v - p).abs() >= threshold,
            None => false,
        };
        if moved {
            let mut slot = axis_slot().lock().unwrap();
            if slot.is_none() {
                *slot = Some(CapturedAxis {
                    name: axis_usage_name(usage),
                    dinput: dinput_names[cap_index],
                });
            }
        }

        if idx >= axis_vec.len() {
            axis_vec.resize(idx + 1, v);
        }
        axis_vec[idx] = v;
    }
}

#[cfg(test)]
mod tests {
    use super::{dinput_axis_names, dinput_devices, dinput_string, DinputInstance};
    use super::{HID_USAGE_PAGE_GENERIC as GENERIC, HID_USAGE_PAGE_SIMULATION as SIMULATION};

    fn instance(id: &str, product: &str, instance_name: &str) -> DinputInstance {
        DinputInstance { id: id.into(), product: product.into(), instance: instance_name.into() }
    }

    #[test]
    fn fixed_axes_keep_their_names_wherever_they_are() {
        // Rz listed before X, and the hat switch in between.
        let values = [(GENERIC, 0x35, 0x35), (GENERIC, 0x39, 0x39), (GENERIC, 0x30, 0x30), (GENERIC, 0x31, 0x31)];
        assert_eq!(dinput_axis_names(&values), vec![Some("RZ"), None, Some("X"), Some("Y")]);
    }

    #[test]
    fn sliders_and_dials_take_u_then_v_in_list_order() {
        let values = [(GENERIC, 0x37, 0x37), (GENERIC, 0x30, 0x30), (GENERIC, 0x36, 0x36), (GENERIC, 0x36, 0x36)];
        assert_eq!(dinput_axis_names(&values), vec![Some("U"), Some("X"), Some("V"), None]);
    }

    #[test]
    fn a_second_value_for_a_taken_axis_becomes_a_slider() {
        // The wheel usage stands for Z, which the Z value took first.
        let values = [(GENERIC, 0x32, 0x32), (GENERIC, 0x38, 0x38)];
        assert_eq!(dinput_axis_names(&values), vec![Some("Z"), Some("U")]);
    }

    #[test]
    fn simulation_controls_stand_for_axes() {
        let values = [(SIMULATION, 0xC8, 0xC8), (SIMULATION, 0xC4, 0xC4), (SIMULATION, 0xC5, 0xC5)];
        assert_eq!(dinput_axis_names(&values), vec![Some("X"), Some("Y"), Some("RZ")]);
    }

    #[test]
    fn a_range_is_named_by_its_first_usage_and_takes_every_slot() {
        // X to Z in one value, then a slider: the range takes X, Y and Z.
        let values = [(GENERIC, 0x30, 0x32), (GENERIC, 0x36, 0x36)];
        assert_eq!(dinput_axis_names(&values), vec![Some("X"), Some("U")]);
    }

    #[test]
    fn dinput_devices_write_the_product_name() {
        let devices = dinput_devices(&[
            instance("A", "Thrustmaster Advance Racer", "Thrustmaster Advance Racer"),
            instance("B", "Logitech G29", "Logitech G29 (VID:046D PID:C24F)"),
        ]);
        let listed: Vec<(&str, &str, &str)> =
            devices.iter().map(|d| (d.path.as_str(), d.name.as_str(), d.label.as_str())).collect();
        assert_eq!(
            listed,
            vec![
                ("A", "Thrustmaster Advance Racer", "Thrustmaster Advance Racer"),
                ("B", "Logitech G29", "Logitech G29 (VID:046D PID:C24F)"),
            ]
        );
    }

    #[test]
    fn dinput_device_without_instance_name_shows_its_product_name() {
        let devices = dinput_devices(&[instance("A", "Wheel", "")]);
        assert_eq!(devices[0].label, "Wheel");
    }

    #[test]
    fn dinput_devices_without_a_product_name_are_left_out() {
        let devices = dinput_devices(&[instance("A", "", "Controller"), instance("B", "Wheel", "Wheel")]);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].path, "B");
        assert_eq!(devices[0].name, "Wheel");
    }

    #[test]
    fn dinput_string_stops_at_the_terminator_and_trims() {
        let mut units = [0u16; 8];
        for (i, u) in " Wheel \u{0}".encode_utf16().enumerate() {
            units[i] = u;
        }
        assert_eq!(dinput_string(&units), "Wheel");
    }
}
