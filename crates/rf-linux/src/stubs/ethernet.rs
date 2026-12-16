//! Wired network cards and turning one on or off (stubbed on Linux).

/// A wired network card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    /// Its name as Windows shows it in Network Connections ("Ethernet").
    pub name: String,
    /// Turned on (not disabled).
    pub enabled: bool,
}

/// `*IfType` of an Ethernet card (IF_TYPE_ETHERNET_CSMACD), and `Characteristics`' NCF_PHYSICAL.
const IF_TYPE_ETHERNET: u32 = 6;
const NCF_PHYSICAL: u32 = 0x4;

/// Whether a card's driver values make it a wired card in the machine. Pure.
pub fn is_wired_card(if_type: Option<u32>, characteristics: Option<u32>) -> bool {
    if_type == Some(IF_TYPE_ETHERNET) && characteristics.is_some_and(|c| c & NCF_PHYSICAL != 0)
}

/// The wired cards of this PC, turned on or off, by their names.
pub fn adapters() -> Vec<Adapter> {
    Vec::new()
}

/// What a request to turn a card on or off came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The user said no to Windows' question (UAC).
    Declined,
    Failed,
}

/// The arguments `netsh` gets to turn the card `name` on or off. Pure.
pub fn netsh_args(name: &str, on: bool) -> String {
    let name: String = name.chars().filter(|c| *c != '"').collect();
    format!("interface set interface name=\"{name}\" admin={}", if on { "enabled" } else { "disabled" })
}

/// Turns the card `name` on or off.
pub fn set_enabled(_name: &str, _on: bool) -> Outcome {
    Outcome::Failed
}
