//! The Ethernet button in the Linux control centre (#4875). Use only
//! connections NetworkManager already lists for this interface. Asking it
//! to connect a bare device can create a new, persistent connection.
use super::{Link, NetworkSnapshot, Reach, output_of, run_silent, wireless::uuid};
use crate::ethernet::Outcome;
use std::net::IpAddr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub enabled: bool,
    pub network: NetworkSnapshot,
    profile: String,
}

#[derive(Default)]
struct Device {
    name: String,
    ethernet: bool,
    enabled: Option<bool>,
    active: Option<String>,
    available: Vec<String>,
    network: NetworkSnapshot,
    reach: [u8; 2],
}

impl Device {
    fn card(self) -> Option<Adapter> {
        if !self.ethernet || self.name.is_empty() || self.name.starts_with('-') || self.name.contains('/')
            || matches!(self.name.as_str(), "." | "..") || self.name.chars().any(char::is_control)
        {
            return None;
        }
        let enabled = self.enabled?;
        // Without a saved profile there would be no way to turn it back
        // on. Do not choose between unrelated configurations for a socket.
        let [profile] = self.available.as_slice() else { return None };
        if enabled && self.active.as_ref() != Some(profile) { return None; }
        // The default route may be Wi-Fi. Its addresses and DNS do not
        // belong in the Ethernet detail, even while both are connected.
        let mut network = NetworkSnapshot { available: true, ..Default::default() };
        if enabled {
            network = self.network;
            network.available = true;
            network.link = Link::Ethernet;
            network.reach = match self.reach {
                [4, _] | [_, 4] | [0, 0] => Reach::Internet,
                [2, _] | [_, 2] => Reach::SignIn,
                _ => Reach::Local,
            };
        }
        Some(Adapter { name: self.name, enabled, network, profile: profile.clone() })
    }
}

fn parse(text: &str) -> Vec<Adapter> {
    let mut out = Vec::new();
    let mut device = Device::default();
    for line in text.lines() {
        // In multiline mode nmcli leaves colons in the profile name
        // unescaped. Only the first colon separates the field (#4875).
        let Some((field, value)) = line.split_once(':') else { continue };
        match field {
            "GENERAL.DEVICE" => {
                out.extend(std::mem::take(&mut device).card());
                device.name = value.to_owned();
            }
            "GENERAL.TYPE" => device.ethernet = value == "ethernet",
            "GENERAL.STATE" => device.enabled = match value.split_whitespace().next() {
                Some("30") => Some(false), // NM_DEVICE_STATE_DISCONNECTED
                Some("100") if !value.contains("externally") => Some(true),
                _ => None,
            },
            "GENERAL.CON-UUID" if uuid(value) => device.active = Some(value.to_owned()),
            "GENERAL.IP4-CONNECTIVITY" | "GENERAL.IP6-CONNECTIVITY" => {
                let v6 = field == "GENERAL.IP6-CONNECTIVITY";
                device.reach[usize::from(v6)] = value.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            }
            key if key.starts_with("IP4.ADDRESS") || key.starts_with("IP6.ADDRESS") => {
                if device.network.address.is_none() && let Some((ip, _)) = value.split_once('/')
                    && let Ok(ip) = ip.parse::<IpAddr>() && !ip.is_unspecified() && !ip.is_loopback()
                {
                    device.network.address = Some(ip.to_string());
                }
            }
            "IP4.GATEWAY" | "IP6.GATEWAY" if device.network.gateway.is_none() => {
                device.network.gateway = value.parse::<IpAddr>().ok().filter(|ip| !ip.is_unspecified()).map(|ip| ip.to_string());
            }
            key if key.starts_with("IP4.DNS") || key.starts_with("IP6.DNS") => {
                if let Ok(ip) = value.parse::<IpAddr>() { device.network.dns.push(ip.to_string()); }
            }
            key if key.starts_with("CONNECTIONS.AVAILABLE-CONNECTIONS") => {
                if let Some((id, _)) = value.split_once(" | ") && uuid(id) {
                    device.available.push(id.to_owned());
                }
            }
            _ => {}
        }
    }
    out.extend(device.card());
    out
}

fn read() -> Vec<Adapter> {
    let fields = concat!("GENERAL.DEVICE,GENERAL.TYPE,GENERAL.STATE,GENERAL.CON-UUID,GENERAL.IP4-CONNECTIVITY,",
        "GENERAL.IP6-CONNECTIVITY,CONNECTIONS.AVAILABLE-CONNECTIONS,IP4.ADDRESS,IP4.GATEWAY,IP4.DNS,IP6.ADDRESS,IP6.GATEWAY,IP6.DNS");
    output_of(&["nmcli", "-w", "2", "-t", "-e", "yes", "-m", "multiline", "-f", fields, "device", "show"])
        .map_or_else(Vec::new, |text| parse(&text))
}

pub fn adapters() -> Vec<Adapter> {
    let mut cards = read();
    for card in cards.iter_mut().filter(|c| c.enabled) {
        card.network.speed_mbps = std::fs::read_to_string(format!("/sys/class/net/{}/speed", card.name))
            .ok().and_then(|s| s.trim().parse().ok()).filter(|&n| n > 0);
    }
    cards
}

pub fn set_enabled(shown: &Adapter, on: bool) -> Outcome {
    let Some(card) = read().into_iter().find(|c| c.name == shown.name && c.profile == shown.profile) else { return Outcome::Declined };
    if card.enabled == on { return Outcome::Done; }
    let ok = if on {
        run_silent(&["nmcli", "-w", "15", "connection", "up", "uuid", &card.profile, "ifname", &card.name])
    } else {
        run_silent(&["nmcli", "-w", "8", "device", "disconnect", &card.name])
    };
    if ok { Outcome::Done } else { Outcome::Failed }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "2143bdb1-6777-4b94-936b-839b8427db85";

    #[test]
    fn only_managed_wired_devices_with_an_unambiguous_saved_connection_get_buttons() {
        let profile = format!("CONNECTIONS.AVAILABLE-CONNECTIONS[1]:{ID} | Local: wired");
        let card = |name, kind, state, profiles: &str| format!("GENERAL.DEVICE:{name}\nGENERAL.TYPE:{kind}\nGENERAL.STATE:{state}\nGENERAL.CON-UUID:{ID}\n{profiles}\n");
        let text = [
            card("wlan0", "wifi", "100 (connected)", &profile),
            card("eth0", "ethernet", "100 (connected)", &profile),
            card("eth1", "ethernet", "30 (disconnected)", &profile),
            card("docker0", "bridge", "100 (connected)", &profile),
            card("bad", "ethernet", "10 (unmanaged)", &profile),
            card("busy", "ethernet", "100 (connected (externally))", &profile),
            card("guest", "ethernet", "30 (disconnected)", ""),
            card("-x", "ethernet", "100 (connected)", &profile),
            card("many", "ethernet", "30 (disconnected)", &format!("{profile}\n{profile}")),
        ].concat();
        let cards = parse(&text);
        assert_eq!(cards.len(), 2);
        assert_eq!((cards[0].name.as_str(), cards[0].enabled, cards[0].profile.as_str()), ("eth0", true, ID));
        assert_eq!((cards[1].name.as_str(), cards[1].enabled, cards[1].profile.as_str()), ("eth1", false, ID));
        assert_eq!(cards[1].network.link, Link::Disconnected);
    }

    #[test]
    fn the_tile_uses_the_wired_address_and_connectivity_even_on_wifi() {
        let data = format!("GENERAL.DEVICE:eth0\nGENERAL.TYPE:ethernet\nGENERAL.STATE:100 (connected)\nGENERAL.CON-UUID:{ID}\n\
            GENERAL.IP4-CONNECTIVITY:2 (portal)\nGENERAL.IP6-CONNECTIVITY:1 (none)\nCONNECTIONS.AVAILABLE-CONNECTIONS[1]:{ID} | Home\n\
            IP4.ADDRESS[1]:192.0.2.12/24\nIP4.GATEWAY:192.0.2.1\nIP4.DNS[1]:192.0.2.2\nIP6.DNS[1]:2001:db8::2\n");
        let cards = parse(&data);
        let n = &cards[0].network;
        assert_eq!(n.reach, Reach::SignIn);
        assert_eq!(n.address.as_deref(), Some("192.0.2.12"));
        assert_eq!(n.gateway.as_deref(), Some("192.0.2.1"));
        assert_eq!(n.dns, ["192.0.2.2", "2001:db8::2"]);
    }
}
