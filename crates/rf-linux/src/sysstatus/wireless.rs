//! NetworkManager integration for the dock (#4875). Read the same cached
//! observations as nmcli, and address a click to a profile or access point.
use super::{output_of, run_silent, radio::Power, wifi::{self, Auth, Listing, Network, WifiSnapshot}};
use crate::dbus::{SessionBus, Writer};

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";

fn fields(line: &str) -> Vec<String> {
    // In terse mode nmcli escapes both the delimiter and the backslash.
    let mut out = Vec::new();
    let mut item = String::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => item.push(chars.next().unwrap_or('\\')),
            ':' => out.push(std::mem::take(&mut item)),
            _ => item.push(ch),
        }
    }
    out.push(item);
    out
}

fn state(text: &str) -> Option<Power> {
    match text.trim() {
        "enabled:enabled" => Some(Power::On),
        "enabled:disabled" => Some(Power::Off),
        "disabled:disabled" | "disabled:enabled" => Some(Power::Disabled),
        _ => None,
    }
}

pub(super) fn power() -> Option<Power> {
    let devices = output_of(&["nmcli", "-w", "2", "-t", "-f", "TYPE,STATE", "device", "status"])?;
    if !devices.lines().any(|line| line.strip_prefix("wifi:").is_some_and(|s| s != "unmanaged")) { return None; }
    state(&output_of(&["nmcli", "-w", "2", "-t", "-f", "WIFI-HW,WIFI", "general", "status"])?)
}

pub(super) fn enable(on: bool) {
    if matches!(power(), Some(Power::On | Power::Off)) {
        run_silent(&["nmcli", "-w", "5", "radio", "wifi", if on { "on" } else { "off" }]);
    }
}

pub(super) fn uuid(s: &str) -> bool {
    s.len() == 36 && s.bytes().enumerate().all(|(i, b)| if matches!(i, 8|13|18|23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

fn profiles(text: &str) -> Vec<(String, String)> {
    // Unlike the columns of "device wifi list", a multiline field has
    // just one delimiter. Colons and backslashes belong to the SSID (#4875).
    text.split("\n\n").filter_map(|block| {
        let mut id = None;
        let mut name = None;
        for line in block.lines() {
            match line.split_once(':')? {
                ("connection.uuid", value) if id.is_none() && uuid(value) => id = Some(value.to_owned()),
                ("802-11-wireless.ssid", value) if name.is_none() => name = Some(value.to_owned()),
                _ => return None,
            }
        }
        Some((name?, id?))
    }).collect()
}

fn saved() -> Vec<(String, String)> {
    // A connection name can be edited independently of its SSID. Read
    // both fields for all Wi-Fi profiles in one process, without secrets.
    let list = output_of(&["nmcli", "-w", "2", "-t", "-f", "UUID,TYPE", "connection", "show"]).unwrap_or_default();
    let mut args = vec!["nmcli", "-w", "3", "-t", "-e", "no", "-m", "multiline", "-f", "802-11-wireless.ssid,connection.uuid", "connection", "show"];
    let empty = args.len();
    for id in list.lines().filter_map(|s| s.strip_suffix(":802-11-wireless")).filter(|s| uuid(s)).take(512) {
        args.extend(["uuid", id]);
    }
    if args.len() == empty { return Vec::new(); }
    output_of(&args).map_or_else(Vec::new, |text| profiles(&text))
}

struct AccessPoint {
    net: Network,
    path: String,
    device: String,
}

fn nm_path(path: &str, kind: &str) -> bool {
    path.strip_prefix(ROOT).and_then(|s| s.strip_prefix(kind))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_ap(line: &str, known: &[(String, String)]) -> Option<AccessPoint> {
    let cols = fields(line);
    let [active, ssid, quality, security, path, device] = cols.as_slice() else { return None };
    if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control)
        || !nm_path(path, "/AccessPoint/") || device.is_empty() || device.starts_with('-') { return None; }
    let secured = !matches!(security.as_str(), "" | "--");
    let auth = if security.contains("802.1X") || security.contains("EAP") { Auth::Other }
        else if security.contains("WPA2") { Auth::Wpa2 }
        else if security.contains("WPA3") { Auth::Wpa3 }
        else { Auth::Other };
    let net = Network {
        ssid: ssid.clone(), bars: wifi::bars_of_quality(quality.parse().ok()?), secured,
        profile: known.iter().find(|(s, _)| s == ssid).map(|(_, id)| id.clone()),
        connected: active == "*", auth,
    };
    Some(AccessPoint { net, path: path.clone(), device: device.clone() })
}

fn list(scan: bool) -> Option<Vec<AccessPoint>> {
    let text = output_of(&["nmcli", "-w", "6", "-t", "-e", "yes", "-f", "IN-USE,SSID,SIGNAL,SECURITY,DBUS-PATH,DEVICE",
        "device", "wifi", "list", "--rescan", if scan { "yes" } else { "no" }])?;
    let known = saved();
    Some(text.lines().filter_map(|l| parse_ap(l, &known)).collect())
}

pub(super) fn read(scan: bool) -> WifiSnapshot {
    let Some(power) = power() else { return WifiSnapshot::default() };
    let mut snap = WifiSnapshot { available: true, power, ..Default::default() };
    if power == Power::On {
        match list(scan) {
            Some(aps) => snap.networks = wifi::merged(aps.into_iter().map(|ap| ap.net).collect()),
            None => snap.listing = Listing::Denied,
        }
    }
    snap
}

pub(super) fn disconnect(ssid: &str) {
    if let Some(ap) = list(false).into_iter().flatten().find(|ap| ap.net.connected && ap.net.ssid == ssid) {
        run_silent(&["nmcli", "-w", "8", "device", "disconnect", &ap.device]);
    }
}

fn str_prop(w: &mut Writer, name: &str, value: &str) {
    w.pad(8);
    w.string(name);
    w.signature("s");
    w.string(value);
}

// Only NetworkManager receives the passphrase. It never goes through
// argv, a temporary file or the dock's settings. A one-time connection
// disappears from NetworkManager on disconnect.
fn activation(ap: &AccessPoint, device: &str, user: &str, password: Option<&str>, auto: bool) -> Option<Vec<u8>> {
    if !nm_path(device, "/Devices/") || user.is_empty() || user.contains([':', '\0']) { return None; }
    let security = match (ap.net.secured, password, ap.net.auth) {
        (false, None, _) => None,
        (true, Some(p), Auth::Wpa2) if wifi::valid_password(p) => Some(("wpa-psk", p)),
        (true, Some(p), Auth::Wpa3) if wifi::valid_password(p) => Some(("sae", p)),
        _ => return None,
    };
    let mut w = Writer::new();
    w.array(8, |w| {
        w.string("connection");
        w.array(8, |w| {
            str_prop(w, "type", "802-11-wireless");
            str_prop(w, "id", &ap.net.ssid);
            w.pad(8); w.string("autoconnect"); w.signature("b"); w.u32(u32::from(auto));
            w.pad(8); w.string("permissions"); w.signature("as");
            w.array(4, |w| w.string(&format!("user:{user}:")));
        });
        w.pad(8); w.string("802-11-wireless");
        w.array(8, |w| {
            w.string("ssid"); w.signature("ay");
            w.array(1, |w| for &b in ap.net.ssid.as_bytes() { w.u8(b); });
        });
        if let Some((mode, password)) = security {
            w.pad(8); w.string("802-11-wireless-security");
            w.array(8, |w| {
                str_prop(w, "key-mgmt", mode);
                str_prop(w, "psk", password);
            });
        }
    });
    w.string(device);
    w.string(&ap.path);
    w.array(8, |w| str_prop(w, "persist", if auto { "disk" } else { "volatile" }));
    Some(w.into_bytes())
}

pub(super) fn join(ssid: &str, password: Option<&str>, auto: bool) {
    let Some(aps) = list(false) else { return };
    let Some(ap) = aps.iter().filter(|a| a.net.ssid == ssid).max_by_key(|a| (a.net.secured, a.net.bars)) else { return };
    if let Some(id) = &ap.net.profile {
        if password.is_none() { run_silent(&["nmcli", "-w", "15", "connection", "up", "uuid", id]); }
        return;
    }
    let Some(path) = output_of(&["nmcli", "-w", "2", "-g", "GENERAL.DBUS-PATH", "device", "show", &ap.device]) else { return };
    let Some(user) = output_of(&["id", "-un"]) else { return };
    let Some(data) = activation(ap, path.trim(), user.trim(), password, auto) else { return };
    let Ok(mut bus) = SessionBus::system() else { return };
    if let Ok(serial) = bus.send_call(NM, ROOT, NM, "AddAndActivateConnection2", Some("a{sa{sv}}ooa{sv}"), &data) {
        let _ = bus.wait_reply(serial);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "78de3332-e62e-4ede-93fb-d7c1307034cd";
    const DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/3";
    const AP: &str = "/org/freedesktop/NetworkManager/AccessPoint/31";

    #[test]
    fn a_renamed_profile_can_rejoin_a_network_with_escaped_punctuation() {
        let saved = profiles(&format!("802-11-wireless.ssid:Café:Гость\\1\nconnection.uuid:{ID}\n\nconnection.uuid:bad\n802-11-wireless.ssid:other"));
        let ap = parse_ap(&format!("*:Café\\:Гость\\\\1:77:WPA2 WPA3:{AP}:wifi1"), &saved).unwrap();
        assert_eq!(ap.net.ssid, "Café:Гость\\1");
        assert!(ap.net.connected && ap.net.secured);
        assert_eq!(ap.net.bars, 4);
        assert_eq!(wifi::way_to(&ap.net), Some(wifi::Way::Profile(ID.into())));
        assert_eq!(state("disabled:disabled\n"), Some(Power::Disabled));
        assert_eq!(state("enabled:disabled"), Some(Power::Off));
        assert_eq!(state("unknown"), None);
    }

    #[test]
    fn multiline_profile_values_keep_literal_punctuation_and_do_not_mix_profiles() {
        let other = "2143bdb1-6777-4b94-936b-839b8427db83";
        let text = format!("802-11-wireless.ssid:Library\nconnection.uuid:{ID}\n\n802-11-wireless.ssid:Work: room\\west\nconnection.uuid:{other}\n");
        assert_eq!(profiles(&text), [("Library".into(), ID.into()), ("Work: room\\west".into(), other.into())]);
        assert!(profiles(&text.replace("\n\n", "\n")).is_empty());
    }

    #[test]
    fn enterprise_networks_stay_with_the_desktop_and_passwords_do_not_follow_a_changed_ap() {
        let ap = |kind| parse_ap(&format!(":Library:82:{kind}:{AP}:wifi2"), &[]).unwrap();
        let enterprise = ap("WPA2 802.1X");
        assert!(!enterprise.net.takes_typed_password());
        assert!(activation(&enterprise, DEVICE, "demo", Some("example-key"), false).is_none());
        assert!(activation(&ap(""), DEVICE, "demo", Some("example-key"), false).is_none());
        assert!(activation(&ap("WPA2"), DEVICE, "demo", None, true).is_none());
        assert!(activation(&ap("WPA2"), "/", "demo", Some("example-key"), false).is_none());
        assert!(!wifi::valid_password("example\0key"));
        let body = activation(&ap("WPA3"), DEVICE, "demo", Some("example-key"), false).unwrap();
        for field in ["user:demo:", "volatile", "sae", DEVICE, AP] {
            assert!(body.windows(field.len()).any(|b| b == field.as_bytes()));
        }
    }
}
