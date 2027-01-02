//! The batteries of wireless devices on a USB receiver, asked over HID. The models known are listed in `../devices.txt`, by
//! brand: one whose protocol is already here is one line. A device that is not listed is shown when it publishes a standard HID
//! battery and gives its own name. Only read requests are sent.
//!
//! The message formats are the devices' own (the sources are named in `devices.txt`); the code is ours.

use std::time::Duration;

use windows::Win32::Devices::DeviceAndDriverInstallation::{DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW};
use windows::Win32::Devices::HumanInterfaceDevice::{HIDD_ATTRIBUTES, HIDP_CAPS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid, HidD_GetInputReport, HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature, HIDP_VALUE_CAPS, HidP_Feature, HidP_GetCaps, HidP_GetSpecificValueCaps, HidP_GetUsageValue, HidP_Input, PHIDP_PREPARSED_DATA};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile};
use windows::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::UI::Input::XboxController::{BATTERY_DEVTYPE_GAMEPAD, BATTERY_TYPE_ALKALINE, BATTERY_TYPE_NIMH, XINPUT_BATTERY_INFORMATION, XInputGetBatteryInformation};
use windows::core::PCWSTR;

/// The list the application is built with.
const LIST: &str = include_str!("../devices.txt");

#[derive(Clone)]
enum Proto {
    Maxwell,
    /// `report`: the report number; `step`: what one unit of the level is worth.
    Flydigi { report: u8, step: u8 },
    /// Listed for its name only: the level comes from XInput.
    XInput,
    Razer(u8),
    SteelMouse(u8),
    SteelMouseAa,
    Arctis1,
    Arctis7,
    Arctis7Plus,
    ArctisNova5,
    ArctisNova7 { steps: bool },
    ArctisNovaPro,
    CorsairVoid,
    DualSense,
    DualShock4,
    Logitech,
    HyperXCloud2,
    HyperXCloud3S,
    HyperXAlpha,
    HyperXAlpha2,
    HyperXFlight,
    GameBuds,
    EightBitDo,
    Query(Query),
}

/// A request and where its answer holds the level, all written in the list.
#[derive(Clone, Default)]
struct Query {
    /// "output", "feature", "feature-input" or "listen".
    via: String,
    report: u8,
    send: Vec<u8>,
    /// Requests sent before it, whose answers are not read.
    first: Vec<Vec<u8>>,
    /// The byte holding the level, and what it is multiplied by.
    at: usize,
    scale: u16,
    /// Bytes an answer must have.
    expect: Vec<(usize, u8)>,
}

/// Which of a device's HID collections takes the request.
#[derive(Clone, Copy)]
enum Link {
    /// By usage page, and usage (0: any).
    Page(u16, u16),
    /// By USB interface number.
    Interface(u8),
    /// The one with a 90-byte feature report (Razer).
    Feature,
    /// The vendor-defined ones.
    Vendor,
    /// The game pad itself.
    Gamepad,
}

struct Model {
    vendor: u16,
    /// 0: any.
    product: u16,
    link: Link,
    name: String,
    kind: String,
    protocol: Proto,
}

fn hex(text: &str) -> Option<u16> {
    u16::from_str_radix(text.trim_start_matches("0x"), 16).ok()
}

fn bytes(text: &str) -> Option<Vec<u8>> {
    (0..text.len()).step_by(2).map(|i| text.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok())).collect()
}

fn query(text: &str) -> Option<Query> {
    let mut q = Query { scale: 1, ..Default::default() };
    for part in text.split_whitespace() {
        let (key, value) = part.split_once('=')?;
        match key {
            "via" => q.via = value.to_string(),
            "rid" => q.report = hex(value)? as u8,
            "send" if value != "-" => q.send = bytes(value)?,
            "first" => q.first = value.split('/').map(bytes).collect::<Option<_>>()?,
            "level" => {
                let (at, scale) = value.split_once('x')?;
                (q.at, q.scale) = (at.parse().ok()?, scale.parse().ok()?);
            }
            "expect" => {
                for pair in value.split(',') {
                    let (at, byte) = pair.split_once(':')?;
                    q.expect.push((at.parse().ok()?, hex(byte)? as u8));
                }
            }
            _ => {}
        }
    }
    Some(q)
}

fn protocol(text: &str) -> Option<Proto> {
    let (word, rest) = text.split_once(' ').unwrap_or((text, ""));
    Some(match word {
        "maxwell" => Proto::Maxwell,
        "flydigi" => Proto::Flydigi { report: 3, step: 20 },
        "flydigi-plain" => Proto::Flydigi { report: 0, step: 20 },
        "flydigi-tenths" => Proto::Flydigi { report: 0, step: 10 },
        "xinput" => Proto::XInput,
        "razer" => Proto::Razer(hex(rest)? as u8),
        "steel-mouse" => Proto::SteelMouse(hex(rest)? as u8),
        "steel-mouse-aa" => Proto::SteelMouseAa,
        "arctis1" => Proto::Arctis1,
        "arctis7" => Proto::Arctis7,
        "arctis7plus" => Proto::Arctis7Plus,
        "nova5" => Proto::ArctisNova5,
        "nova7" => Proto::ArctisNova7 { steps: false },
        "nova7-steps" => Proto::ArctisNova7 { steps: true },
        "novapro" => Proto::ArctisNovaPro,
        "corsair-void" => Proto::CorsairVoid,
        "dualsense" => Proto::DualSense,
        "dualshock4" => Proto::DualShock4,
        "hidpp" => Proto::Logitech,
        "hyperx-cloud2" => Proto::HyperXCloud2,
        "hyperx-cloud3s" => Proto::HyperXCloud3S,
        "hyperx-alpha" => Proto::HyperXAlpha,
        "hyperx-alpha2" => Proto::HyperXAlpha2,
        "hyperx-flight" => Proto::HyperXFlight,
        "gamebuds" => Proto::GameBuds,
        "8bitdo" => Proto::EightBitDo,
        "query" => Proto::Query(query(rest)?),
        _ => return None,
    })
}

fn link(text: &str) -> Option<Link> {
    if let Some(page) = text.strip_prefix("page:") {
        let (page, usage) = page.split_once('/').unwrap_or((page, "0"));
        return Some(Link::Page(hex(page)?, hex(usage)?));
    }
    if let Some(n) = text.strip_prefix("mi:") {
        return Some(Link::Interface(n.parse().ok()?));
    }
    match text {
        "feature90" => Some(Link::Feature),
        "vendor" => Some(Link::Vendor),
        "gamepad" => Some(Link::Gamepad),
        _ => None,
    }
}

/// One model per product id of every well-formed line; a line that cannot be read is skipped.
fn parse(list: &str) -> Vec<Model> {
    let mut models = Vec::new();
    for line in list.lines().filter(|l| !l.starts_with('#')) {
        let fields: Vec<&str> = line.split('|').map(str::trim).collect();
        let [name, kind, ids, on, how] = fields[..] else { continue };
        let Some((vendor, products)) = ids.split_once(':') else { continue };
        let (Some(vendor), Some(on), Some(how)) = (hex(vendor), link(on), protocol(how)) else { continue };
        for product in products.split(',').filter_map(hex) {
            models.push(Model { vendor, product, link: on, name: name.to_string(), kind: kind.to_string(), protocol: how.clone() });
        }
    }
    models
}

/// A device that answered.
pub struct Battery {
    pub name: String,
    /// Empty when the device does not say what it is.
    pub kind: String,
    pub level: u8,
}

/// Every device that is on and tells its level. `extra`: the person's own lines, which come before the built-in ones.
/// Blocks (up to a second or two for one that is off).
pub fn read(extra: Option<&str>) -> Vec<Battery> {
    let mut models = parse(extra.unwrap_or_default());
    models.extend(parse(LIST));
    let mut found: Vec<Battery> = Vec::new();
    let mut unlisted = Vec::new();
    let mut pads: Vec<String> = Vec::new();
    for path in hid_paths() {
        let Some(device) = identify(&path) else { continue };
        let listed = models.iter().find(|m| device.is(m));
        let Some(m) = listed else {
            // (a listed device's other collections are not a second device)
            if !models.iter().any(|m| m.vendor == device.vendor && m.product == device.product) {
                unlisted.push((path, device));
            }
            continue;
        };
        if matches!(m.protocol, Proto::XInput) {
            if !pads.contains(&m.name) {
                pads.push(m.name.clone());
            }
            continue;
        }
        let answers = match &m.protocol {
            Proto::Logitech => logitech(&path, &device.caps),
            protocol => level_of(protocol, &path, &device.caps).map(|level| Battery { name: m.name.clone(), kind: m.kind.clone(), level: level.min(100) }).into_iter().collect(),
        };
        for b in answers {
            if !found.iter().any(|x| x.name == b.name) {
                found.push(b);
            }
        }
    }
    for (path, device) in unlisted {
        if let Some(b) = standard(&path, &device.caps)
            && !found.iter().any(|x| x.name == b.name)
        {
            found.push(b);
        }
    }
    xbox(&mut found, &pads);
    found
}

/// A device that is not listed, when it has both a standard HID battery value and a name of its own.
fn standard(path: &[u16], caps: &HIDP_CAPS) -> Option<Battery> {
    let handle = open(path, 0, FILE_FLAGS_AND_ATTRIBUTES(0))?;
    let mut text = [0u16; 128];
    // SAFETY: the length given is the buffer's, in bytes.
    if !unsafe { HidD_GetProductString(handle.0, text.as_mut_ptr().cast(), 256) } {
        return None;
    }
    let name = String::from_utf16_lossy(&text[..text.iter().position(|c| *c == 0).unwrap_or(text.len())]).trim().to_string();
    if !is_a_name(&name) {
        return None;
    }
    let mut data = PHIDP_PREPARSED_DATA::default();
    // SAFETY: freed below, once.
    if !unsafe { HidD_GetPreparsedData(handle.0, &mut data) } {
        return None;
    }
    let level = standard_level(handle.0, caps, data);
    // SAFETY: the data got above.
    unsafe {
        let _ = HidD_FreePreparsedData(data);
    }
    Some(Battery { name, kind: String::new(), level: level? })
}

/// Battery Strength (generic device controls) or the battery system's state of charge, in a feature or input report.
fn standard_level(handle: HANDLE, caps: &HIDP_CAPS, data: PHIDP_PREPARSED_DATA) -> Option<u8> {
    for (page, usage) in [(0x06u16, 0x20u16), (0x85, 0x65), (0x85, 0x64)] {
        for (kind, length) in [(HidP_Feature, caps.FeatureReportByteLength), (HidP_Input, caps.InputReportByteLength)] {
            let mut value = HIDP_VALUE_CAPS::default();
            let mut count = 1u16;
            // SAFETY: room for `count` capabilities; the preparsed data is alive.
            let _ = unsafe { HidP_GetSpecificValueCaps(kind, Some(page), None, Some(usage), &mut value, &mut count, data) };
            if count == 0 || length == 0 || value.LogicalMax <= 0 {
                continue;
            }
            let mut report = vec![0u8; length as usize];
            report[0] = value.ReportID;
            // SAFETY: the length given is the buffer's.
            let got = unsafe {
                if kind == HidP_Feature { HidD_GetFeature(handle, report.as_mut_ptr().cast(), report.len() as u32) } else { HidD_GetInputReport(handle, report.as_mut_ptr().cast(), report.len() as u32) }
            };
            let mut raw = 0u32;
            // SAFETY: the report is the one just read, the data the device's.
            if got && unsafe { HidP_GetUsageValue(kind, page, None, usage, &mut raw, data, &report) }.is_ok() {
                let percent = u64::from(raw) * 100 / value.LogicalMax as u64;
                if (1..=100).contains(&percent) {
                    return Some(percent as u8);
                }
            }
        }
    }
    None
}

/// Whether a product string names a model, not just the receiver or the kind of thing.
fn is_a_name(name: &str) -> bool {
    const VAGUE: [&str; 14] = ["usb", "hid", "receiver", "dongle", "wireless", "device", "2.4g", "2.4ghz", "gaming", "mouse", "keyboard", "headset", "controller", "composite"];
    name.split(|c: char| !(c.is_alphanumeric() || c == '.')).any(|word| word.len() > 1 && !VAGUE.contains(&word.to_lowercase().as_str()))
}

/// Wireless pads as XInput tells them: four steps only. One that reports a cable or no battery type is left out.
/// `pads`: the listed models present; XInput does not say which is which, so a name is used only when there is one.
fn xbox(found: &mut Vec<Battery>, pads: &[String]) {
    let before = found.len();
    for index in 0..4u32 {
        let mut info = XINPUT_BATTERY_INFORMATION::default();
        // SAFETY: `info` is written by the call.
        if unsafe { XInputGetBatteryInformation(index, BATTERY_DEVTYPE_GAMEPAD, &mut info) } != 0 {
            continue;
        }
        if info.BatteryType != BATTERY_TYPE_ALKALINE && info.BatteryType != BATTERY_TYPE_NIMH {
            continue;
        }
        let level = match info.BatteryLevel.0 {
            0 => 5,
            1 => 33,
            2 => 66,
            _ => 100,
        };
        found.push(Battery { name: format!("Xbox controller {}", index + 1), kind: "gamepad".to_string(), level });
    }
    if let [name] = pads
        && found.len() == before + 1
    {
        found[before].name = name.clone();
    }
}

fn level_of(protocol: &Proto, path: &[u16], caps: &HIDP_CAPS) -> Option<u8> {
    match *protocol {
        Proto::Query(ref q) => ask(path, caps, q),
        Proto::Maxwell => {
            let handle = open(path, (GENERIC_READ | GENERIC_WRITE).0, FILE_FLAGS_AND_ATTRIBUTES(0))?;
            audeze(handle.0, caps)
        }
        Proto::Flydigi { report, step } => flydigi(path, caps, report, step),
        Proto::XInput => None,
        Proto::Razer(id) => razer(path, id),
        Proto::SteelMouse(command) => {
            // (through the receiver the command carries the wireless bit; by cable it does not)
            [command | 0x40, command].into_iter().find_map(|c| {
                let r = exchange(path, caps, &[0x00, c])?;
                (r.first() == Some(&c)).then(|| (r.get(1).map_or(0, |v| v & 0x7f)).checked_sub(1)).flatten().map(|v| v.saturating_mul(5))
            })
        }
        Proto::SteelMouseAa => exchange(path, caps, &[0x00, 0xaa, 0x01])?.first().copied().filter(|v| *v <= 100),
        Proto::DualSense => pad(path, caps, &[(0x01, 53), (0x31, 54)], 64),
        Proto::DualShock4 => pad(path, caps, &[(0x01, 30), (0x11, 32)], 64),
        Proto::Logitech => None,
        Proto::HyperXCloud2 => exchange(path, caps, &[0x06, 0xff, 0xbb, 0x02])?.get(7).copied(),
        Proto::HyperXCloud3S => exchange(path, caps, &[0x0c, 0x02, 0x03, 0x01, 0x00, 0x06]).filter(|r| r.get(5) == Some(&0x06))?.get(6).copied(),
        Proto::HyperXAlpha => exchange(path, caps, &[0x21, 0xbb, 0x0b])?.get(3).copied().filter(|l| *l > 0),
        Proto::HyperXAlpha2 => exchange(path, caps, &[0x50, 0x02]).filter(|r| r.first() == Some(&0x51))?.get(2).copied(),
        Proto::HyperXFlight => {
            let r = exchange(path, caps, &[0x21, 0xff, 0x05])?;
            Some(level_of_voltage(u16::from_be_bytes([*r.get(3)?, *r.get(4)?]))).filter(|l| *l > 0)
        }
        Proto::GameBuds => {
            // (the lower of the buds that are out of the case; 3: out)
            let r = exchange(path, caps, &[0x00, 0xb0])?;
            [(3, 5), (4, 6)].iter().filter(|(status, _)| r.get(*status) == Some(&0x03)).filter_map(|(_, level)| r.get(*level).copied()).min()
        }
        Proto::EightBitDo => {
            let handle = open(path, GENERIC_READ.0, FILE_FLAG_OVERLAPPED)?;
            let mut input = vec![0u8; (caps.InputReportByteLength as usize).max(64)];
            overlapped(handle.0, |o| unsafe { ReadFile(handle.0, Some(&mut input), None, Some(o)) })?;
            // (the short report has no battery)
            (caps.InputReportByteLength >= 34 && matches!(input[0], 0x01 | 0x04)).then(|| input[14] & 0x7f)
        }
        ref headset => {
            let request: &[u8] = match *headset {
                Proto::Arctis1 => &[0x06, 0x12],
                Proto::Arctis7 => &[0x06, 0x18],
                Proto::ArctisNovaPro => &[0x06, 0xb0],
                Proto::CorsairVoid => &[0xc9, 0x64],
                _ => &[0x00, 0xb0],
            };
            headset_level(headset, &exchange(path, caps, request)?)
        }
    }
}

/// A request from the list and its answer.
fn ask(path: &[u16], caps: &HIDP_CAPS, q: &Query) -> Option<u8> {
    let handle = open(path, (GENERIC_READ | GENERIC_WRITE).0, FILE_FLAG_OVERLAPPED)?;
    for request in &q.first {
        let mut out = request.clone();
        if q.via.starts_with("feature") {
            out.resize(out.len().max(caps.FeatureReportByteLength as usize), 0);
            // SAFETY: the length given is the buffer's.
            if !unsafe { HidD_SetFeature(handle.0, out.as_ptr().cast(), out.len() as u32) } {
                return None;
            }
        } else {
            out.resize(out.len().max(caps.OutputReportByteLength as usize), 0);
            overlapped(handle.0, |o| unsafe { WriteFile(handle.0, Some(&out), None, Some(o)) })?;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    if q.via.starts_with("feature") && !q.send.is_empty() {
        let mut out = q.send.clone();
        out.resize(out.len().max(caps.FeatureReportByteLength as usize), 0);
        // SAFETY: the length given is the buffer's.
        if !unsafe { HidD_SetFeature(handle.0, out.as_ptr().cast(), out.len() as u32) } {
            return None;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    if q.via == "feature" {
        let mut answer = vec![0u8; (caps.FeatureReportByteLength as usize).max(q.at + 1)];
        answer[0] = q.report;
        // SAFETY: as above.
        if !unsafe { HidD_GetFeature(handle.0, answer.as_mut_ptr().cast(), answer.len() as u32) } {
            return None;
        }
        return answered(q, &answer);
    }
    if q.via == "output" {
        let mut out = q.send.clone();
        out.resize(out.len().max(caps.OutputReportByteLength as usize), 0);
        overlapped(handle.0, |o| unsafe { WriteFile(handle.0, Some(&out), None, Some(o)) })?;
    }
    // (other reports may come first)
    for _ in 0..8 {
        let mut input = vec![0u8; (caps.InputReportByteLength as usize).max(64)];
        overlapped(handle.0, |o| unsafe { ReadFile(handle.0, Some(&mut input), None, Some(o)) })?;
        if input[0] == 0 {
            input.remove(0);
        }
        if let Some(level) = answered(q, &input) {
            return Some(level);
        }
    }
    None
}

fn answered(q: &Query, r: &[u8]) -> Option<u8> {
    if !q.expect.iter().all(|(at, byte)| r.get(*at) == Some(byte)) {
        return None;
    }
    let level = u16::from(*r.get(q.at)?) * q.scale;
    (1..=100).contains(&level).then_some(level as u8)
}

/// The level in a headset's answer; `None` when it says it is off.
fn headset_level(protocol: &Proto, r: &[u8]) -> Option<u8> {
    let at = |i: usize| r.get(i).copied();
    let scaled = |v: u8, max: u16| (u16::from(v).min(max) * 100 / max) as u8;
    match *protocol {
        Proto::Arctis1 if at(2)? != 0x01 => at(3),
        Proto::Arctis7 if at(0)? == 0x06 => at(2),
        Proto::Arctis7Plus if at(0)? == 0xb0 && at(1)? != 0x01 => Some(scaled(at(2)?, 4)),
        Proto::ArctisNova5 if at(0)? == 0xb0 && at(1)? != 0x02 => at(3),
        Proto::ArctisNova7 { steps } if at(0)? == 0xb0 && at(3)? != 0x00 => Some(if steps { scaled(at(2)?, 4) } else { at(2)? }),
        Proto::ArctisNovaPro if at(15)? != 0x01 => Some(scaled(at(6)?, 8)),
        Proto::CorsairVoid if at(0)? == 0x64 && at(4)? != 0x00 => Some(at(2)? & 0x7f),
        _ => None,
    }
}

/// One request and the report that answers it. A leading 0 (a device without report numbers) is taken off.
fn exchange(path: &[u16], caps: &HIDP_CAPS, request: &[u8]) -> Option<Vec<u8>> {
    let handle = open(path, (GENERIC_READ | GENERIC_WRITE).0, FILE_FLAG_OVERLAPPED)?;
    let mut out = vec![0u8; (caps.OutputReportByteLength as usize).max(request.len())];
    out[..request.len()].copy_from_slice(request);
    overlapped(handle.0, |o| unsafe { WriteFile(handle.0, Some(&out), None, Some(o)) })?;
    let mut input = vec![0u8; (caps.InputReportByteLength as usize).max(64)];
    overlapped(handle.0, |o| unsafe { ReadFile(handle.0, Some(&mut input), None, Some(o)) })?;
    if input[0] == 0 {
        input.remove(0);
    }
    Some(input)
}

/// Razer: a 90-byte feature report, class 7 command 0x80; the second argument of the answer is the level out of 255.
fn razer(path: &[u16], transaction: u8) -> Option<u8> {
    let handle = open(path, 0, FILE_FLAGS_AND_ATTRIBUTES(0))?;
    // (byte 0 is the report number)
    let mut request = [0u8; 91];
    request[2] = transaction;
    request[6] = 0x02;
    request[7] = 0x07;
    request[8] = 0x80;
    request[89] = request[3..89].iter().fold(0, |c, b| c ^ b);
    // SAFETY: the buffers live through the calls and their lengths are given.
    unsafe {
        if !HidD_SetFeature(handle.0, request.as_ptr().cast(), 91) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
        let mut answer = [0u8; 91];
        if !HidD_GetFeature(handle.0, answer.as_mut_ptr().cast(), 91) {
            return None;
        }
        // (status 2: done)
        (answer[1] == 0x02 && answer[7] == 0x07 && answer[8] == 0x80).then(|| (u16::from(answer[10]) * 100 / 255) as u8)
    }
}

/// A PlayStation pad sends its state all the time: the battery is read out of it, nothing is sent.
fn pad(path: &[u16], caps: &HIDP_CAPS, reports: &[(u8, usize)], least: usize) -> Option<u8> {
    let handle = open(path, GENERIC_READ.0, FILE_FLAG_OVERLAPPED)?;
    let mut input = vec![0u8; (caps.InputReportByteLength as usize).max(least)];
    overlapped(handle.0, |o| unsafe { ReadFile(handle.0, Some(&mut input), None, Some(o)) })?;
    // (a Bluetooth pad's short report has no battery)
    if caps.InputReportByteLength < 64 {
        return None;
    }
    let (_, at) = reports.iter().find(|(id, _)| *id == input[0])?;
    Some(((input.get(*at)? & 0x0f).min(10) * 10 + 5).min(100))
}

/// Logitech HID++ 2.0: each device behind a receiver (1 to 6), or the device itself (0xff), is asked for its battery feature.
fn logitech(path: &[u16], caps: &HIDP_CAPS) -> Vec<Battery> {
    // (the long report's collection only)
    if caps.Usage != 0x0002 || caps.OutputReportByteLength < 20 {
        return Vec::new();
    }
    let Some(handle) = open(path, (GENERIC_READ | GENERIC_WRITE).0, FILE_FLAG_OVERLAPPED) else { return Vec::new() };
    let ask = |device: u8, feature: u8, function: u8, params: &[u8]| -> Option<[u8; 16]> {
        let mut out = vec![0u8; caps.OutputReportByteLength as usize];
        let function = (function << 4) | 0x0a;
        out[..4].copy_from_slice(&[0x11, device, feature, function]);
        out[4..4 + params.len()].copy_from_slice(params);
        overlapped(handle.0, |o| unsafe { WriteFile(handle.0, Some(&out), None, Some(o)) })?;
        for _ in 0..6 {
            let mut input = vec![0u8; (caps.InputReportByteLength as usize).max(20)];
            overlapped(handle.0, |o| unsafe { ReadFile(handle.0, Some(&mut input), None, Some(o)) })?;
            if input[1] == device && input[2] == feature && input[3] == function {
                return input.get(4..20)?.try_into().ok();
            }
            if input[1] == device && input[2] == 0xff {
                return None;
            }
        }
        None
    };
    let feature = |device: u8, id: u16| ask(device, 0, 0, &id.to_be_bytes()).map(|r| r[0]).filter(|i| *i != 0);
    let mut found = Vec::new();
    for device in [0xff, 1, 2, 3, 4, 5, 6] {
        let level = if let Some(i) = feature(device, 0x1004) {
            ask(device, i, 1, &[]).map(|r| r[0])
        } else if let Some(i) = feature(device, 0x1000) {
            ask(device, i, 0, &[]).map(|r| r[0])
        } else if let Some(i) = feature(device, 0x1001) {
            ask(device, i, 0, &[]).map(|r| level_of_voltage(u16::from_be_bytes([r[0], r[1]])))
        } else {
            None
        };
        let Some(level) = level.filter(|l| (1..=100).contains(l)) else { continue };
        let (mut name, mut kind) = (Vec::new(), "other");
        if let Some(i) = feature(device, 0x0005) {
            let length = ask(device, i, 0, &[]).map_or(0, |r| r[0] as usize).min(48);
            while name.len() < length {
                let Some(part) = ask(device, i, 1, &[name.len() as u8]) else { break };
                name.extend(part.iter().take(length - name.len()));
            }
            kind = match ask(device, i, 2, &[]).map(|r| r[0]) {
                Some(0) => "keyboard",
                Some(3) => "mouse",
                Some(8) => "headset",
                _ => "other",
            };
        }
        let name = if name.is_empty() { "Logitech device".to_string() } else { String::from_utf8_lossy(&name).into_owned() };
        found.push(Battery { name, kind: kind.to_string(), level });
    }
    found
}

/// A lithium cell's voltage as a level, roughly.
fn level_of_voltage(millivolts: u16) -> u8 {
    const CURVE: [(u16, u8); 6] = [(4150, 100), (3950, 80), (3820, 60), (3750, 40), (3680, 20), (3500, 5)];
    CURVE.iter().find(|(v, _)| millivolts >= *v).map_or(0, |(_, l)| *l)
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle this module opened or made, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(path: &[u16], access: u32, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Option<Handle> {
    // SAFETY: `path` ends in NUL.
    unsafe { CreateFileW(PCWSTR(path.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, flags, None) }.ok().map(Handle)
}

/// A HID collection present.
struct Seen {
    vendor: u16,
    product: u16,
    caps: HIDP_CAPS,
    path: String,
}

impl Seen {
    fn is(&self, m: &Model) -> bool {
        let caps = &self.caps;
        m.vendor == self.vendor
            && (m.product == 0 || m.product == self.product)
            && match m.link {
                Link::Page(page, usage) => caps.UsagePage == page && (usage == 0 || caps.Usage == usage),
                // (a device with one interface has no "mi_" in its path)
                Link::Interface(n) => (self.path.contains(&format!("&mi_{n:02x}")) || (n == 0 && !self.path.contains("&mi_"))) && caps.OutputReportByteLength > 0 && caps.UsagePage >= 0xff00,
                Link::Feature => caps.FeatureReportByteLength == 91,
                Link::Vendor => caps.UsagePage >= 0xff00,
                Link::Gamepad => caps.UsagePage == 0x01 && caps.Usage == 0x05,
            }
    }
}

fn identify(path: &[u16]) -> Option<Seen> {
    // (no access asked: mice and keyboards can still be identified)
    let handle = open(path, 0, FILE_FLAGS_AND_ATTRIBUTES(0))?;
    let mut attributes = HIDD_ATTRIBUTES { Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
    let mut caps = HIDP_CAPS::default();
    // SAFETY: the handle is open; the preparsed data is freed once, after its use.
    unsafe {
        if !HidD_GetAttributes(handle.0, &mut attributes) {
            return None;
        }
        let mut data = PHIDP_PREPARSED_DATA::default();
        if !HidD_GetPreparsedData(handle.0, &mut data) {
            return None;
        }
        let got = HidP_GetCaps(data, &mut caps).is_ok();
        let _ = HidD_FreePreparsedData(data);
        if !got {
            return None;
        }
    }
    Some(Seen { vendor: attributes.VendorID, product: attributes.ProductID, caps, path: String::from_utf16_lossy(path).to_lowercase() })
}

/// The device paths of every HID interface present, each NUL-ended.
fn hid_paths() -> Vec<Vec<u16>> {
    let mut paths = Vec::new();
    // SAFETY: the list is made and destroyed here; size fields are set as the API asks and the detail buffer is as long as it said.
    unsafe {
        let guid = HidD_GetHidGuid();
        let Ok(set) = SetupDiGetClassDevsW(Some(&guid), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) else { return paths };
        for index in 0..512u32 {
            let mut iface = SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &guid, index, &mut iface).is_err() {
                break;
            }
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &iface, None, 0, Some(&mut need), None);
            if need == 0 {
                continue;
            }
            let mut buf = vec![0u64; need as usize / 8 + 2];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &iface, Some(detail), need, None, None).is_err() {
                continue;
            }
            let start = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let mut len = 0;
            while *start.add(len) != 0 {
                len += 1;
            }
            paths.push(std::slice::from_raw_parts(start, len + 1).to_vec());
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    paths
}

/// Output report 6: length, route to the headset, then the request `05 5A <len> D6 0C 00`. The answer comes in input report 7.
fn audeze(handle: HANDLE, caps: &HIDP_CAPS) -> Option<u8> {
    let mut out = vec![0u8; (caps.OutputReportByteLength as usize).max(62)];
    out[..10].copy_from_slice(&[0x06, 0x07, 0x80, 0x05, 0x5a, 0x03, 0x00, 0xd6, 0x0c, 0x00]);
    // SAFETY: a synchronous handle; the buffers live through the calls.
    unsafe { WriteFile(handle, Some(&out), None, None) }.ok()?;
    let mut stream = Vec::new();
    for _ in 0..25 {
        std::thread::sleep(Duration::from_millis(50));
        let mut report = vec![0u8; (caps.InputReportByteLength as usize).max(62)];
        report[0] = 0x07;
        // SAFETY: as above, the length given is the buffer's.
        if !unsafe { HidD_GetInputReport(handle, report.as_mut_ptr().cast(), report.len() as u32) } {
            return None;
        }
        let len = report[1] as usize;
        if let Some(fragment) = report.get(3..3 + len) {
            stream.extend_from_slice(fragment);
        }
        if let Some(level) = audeze_level(&stream) {
            return Some(level);
        }
    }
    None
}

/// The level in `05 5D 05 00 D6 0C 00 00 <percent>`, wherever it stands among the other messages.
fn audeze_level(stream: &[u8]) -> Option<u8> {
    stream.windows(9).find(|m| m[0] == 0x05 && m[1] == 0x5d && m[4] == 0xd6 && m[5] == 0x0c).map(|m| m[8].min(100))
}

/// Report 3: `5A A5 01 02 00`; the answer begins `5A A5 01` and its byte 11 holds the state (high half) and the level.
fn flydigi(path: &[u16], caps: &HIDP_CAPS, report: u8, step: u8) -> Option<u8> {
    let handle = open(path, (GENERIC_READ | GENERIC_WRITE).0, FILE_FLAG_OVERLAPPED)?;
    let mut out = vec![0u8; (caps.OutputReportByteLength as usize).max(6)];
    out[..6].copy_from_slice(&[report, 0x5a, 0xa5, 0x01, 0x02, 0x00]);
    let mut input = vec![0u8; (caps.InputReportByteLength as usize).max(33)];
    overlapped(handle.0, |o| unsafe { WriteFile(handle.0, Some(&out), None, Some(o)) })?;
    // (the receiver sends other reports too: a few are read until the answer comes)
    for _ in 0..40 {
        overlapped(handle.0, |o| unsafe { ReadFile(handle.0, Some(&mut input), None, Some(o)) })?;
        if let Some(level) = flydigi_level(&input, step) {
            return Some(level);
        }
    }
    None
}

fn flydigi_level(report: &[u8], step: u8) -> Option<u8> {
    let start = report.windows(3).take(2).position(|w| w == [0x5a, 0xa5, 0x01])?;
    let byte = *report.get(start + 11)?;
    match byte >> 4 {
        0 | 1 => Some((byte & 0x0f).saturating_mul(step).min(100)),
        2 => Some(100),
        _ => None,
    }
}

/// Runs one overlapped transfer and waits for it at most a quarter of a second.
fn overlapped(handle: HANDLE, start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>) -> Option<()> {
    // SAFETY: the event and the OVERLAPPED live until the transfer has ended or been cancelled and waited for.
    unsafe {
        let event = Handle(CreateEventW(None, true, false, PCWSTR::null()).ok()?);
        let mut state = OVERLAPPED { hEvent: event.0, ..Default::default() };
        // (an error here is usually "still pending"; a real failure shows in the result below)
        let started = start(&mut state);
        let mut done = 0;
        if started.is_err() && windows::Win32::Foundation::GetLastError() != windows::Win32::Foundation::ERROR_IO_PENDING {
            return None;
        }
        if WaitForSingleObject(event.0, 250) != WAIT_OBJECT_0 {
            let _ = CancelIo(handle);
            let _ = GetOverlappedResult(handle, &state, &mut done, true);
            return None;
        }
        GetOverlappedResult(handle, &state, &mut done, false).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_the_list_is_read() {
        for line in LIST.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
            assert!(!parse(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn a_receivers_own_word_is_not_a_name() {
        assert!(is_a_name("AB13X Headset"));
        assert!(!is_a_name("USB Receiver"));
        assert!(!is_a_name("2.4G Wireless Device"));
    }

    #[test]
    fn the_levels_are_read_from_the_answers() {
        assert_eq!(audeze_level(&[0x05, 0x5b, 3, 0, 0xd6, 0x0c, 0, 0x05, 0x5d, 5, 0, 0xd6, 0x0c, 0, 0, 95]), Some(95));
        let mut pad = [0u8; 32];
        pad[..4].copy_from_slice(&[0x03, 0x5a, 0xa5, 0x01]);
        pad[12] = 0x04;
        assert_eq!(flydigi_level(&pad, 20), Some(80));
    }
}
