//! Which encoder a video conversion runs on: the names of the choices, and the order they are tried in. Pure: the cards themselves
//! are asked of Windows in `rf_win::video_encoders`, the speed test is run by rf-app's `video_converter`.
//!
//! WHY. Windows gives a conversion the encoder of the graphics card the program runs on, which on a laptop with two is the slow one:
//! 300 pictures of 4K took 23 s as AV1 on an Intel UHD and 3 s on the RTX 4080 beside it. No list of cards says which is
//! the faster one on a PC, so each is tried for a moment and the result kept.

use crate::video::VideoTarget;

/// What encodes the pictures of a video.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Encoder {
    /// Whatever Windows picks: its encoder for the card the program runs on, else its own on the CPU.
    #[default]
    Windows,
    /// The graphics card of this PCI vendor and device; `nth` tells two of the same kind apart (0 is the first).
    Card { vendor: u16, device: u16, nth: u8 },
    /// Windows' own encoder, on the CPU.
    Cpu,
}

impl Encoder {
    /// The word for it on the helper's command line, in the settings and in the kept test results.
    pub fn key(self) -> String {
        match self {
            Self::Windows => "windows".into(),
            Self::Cpu => "cpu".into(),
            Self::Card { vendor, device, nth } => format!("{vendor:04x}-{device:04x}-{nth}"),
        }
    }

    pub fn of_key(word: &str) -> Option<Self> {
        match word {
            "windows" => return Some(Self::Windows),
            "cpu" => return Some(Self::Cpu),
            _ => {}
        }
        let mut parts = word.split('-');
        let card = Self::Card {
            vendor: u16::from_str_radix(parts.next()?, 16).ok()?,
            device: u16::from_str_radix(parts.next()?, 16).ok()?,
            nth: parts.next()?.parse().ok()?,
        };
        parts.next().is_none().then_some(card)
    }
}

/// The video formats that have encoders to choose from, in the order the settings show them.
pub const ENCODED: [VideoTarget; 3] = [VideoTarget::Mp4H264, VideoTarget::Mp4Hevc, VideoTarget::Mp4Av1];

/// Another card is taken in place of the one the program runs on only when it is this many times as fast: a small gain is not worth
/// waking a laptop's second card and its battery use.
pub const CLEARLY_FASTER: f64 = 1.5;

/// The order to try `cards` in (the one the program runs on first), from the pictures a second each did in the test: the first one,
/// unless another is [`CLEARLY_FASTER`], then the others by speed. A card with no speed (it did not start, or not in time) goes last.
pub fn best_first(cards: &[Encoder], speeds: &[(Encoder, f64)]) -> Vec<Encoder> {
    let speed = |e: &Encoder| speeds.iter().find(|(s, _)| s == e).map_or(0.0, |(_, v)| *v);
    let mut order = cards.to_vec();
    // (a stable sort: cards of the same speed keep their order)
    order.sort_by(|a, b| speed(b).total_cmp(&speed(a)));
    if let Some(own) = cards.first()
        && speed(own) > 0.0
        && speed(&order[0]) < speed(own) * CLEARLY_FASTER
    {
        order.retain(|e| e != own);
        order.insert(0, *own);
    }
    order
}

/// `order` with `chosen` (the user's own pick) before the others, when the PC still has it.
pub fn chosen_first(mut order: Vec<Encoder>, chosen: Encoder) -> Vec<Encoder> {
    if let Some(i) = order.iter().position(|e| *e == chosen) {
        let e = order.remove(i);
        order.insert(0, e);
    }
    order
}

/// `order` after `failed` could not make a file that another one could: the rest of a selection is not begun on it again.
pub fn put_last(order: &mut Vec<Encoder>, failed: Encoder) {
    if let Some(i) = order.iter().position(|e| *e == failed) {
        let e = order.remove(i);
        order.push(e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTEL: Encoder = Encoder::Card { vendor: 0x8086, device: 0xa788, nth: 0 };
    const NVIDIA: Encoder = Encoder::Card { vendor: 0x10de, device: 0x27e0, nth: 0 };
    const AMD: Encoder = Encoder::Card { vendor: 0x1002, device: 0x744c, nth: 1 };

    #[test]
    fn an_encoders_word_is_read_back() {
        for e in [Encoder::Windows, Encoder::Cpu, INTEL, NVIDIA, AMD] {
            assert_eq!(Encoder::of_key(&e.key()), Some(e));
        }
        assert_eq!(NVIDIA.key(), "10de-27e0-0");
        for bad in ["", "gpu", "10de", "10de-27e0", "10de-27e0-0-1", "xyz-27e0-0", "10de-27e0-999"] {
            assert_eq!(Encoder::of_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_own_card_stays_unless_another_is_clearly_faster() {
        let cards = [INTEL, NVIDIA];
        assert_eq!(best_first(&cards, &[(INTEL, 100.0), (NVIDIA, 140.0)]), [INTEL, NVIDIA], "a small gain");
        assert_eq!(best_first(&cards, &[(INTEL, 13.0), (NVIDIA, 90.0)]), [NVIDIA, INTEL]);
        assert_eq!(best_first(&cards, &[(INTEL, 100.0), (NVIDIA, 20.0)]), [INTEL, NVIDIA]);
    }

    #[test]
    fn a_card_that_did_not_start_goes_last() {
        assert_eq!(best_first(&[INTEL, NVIDIA], &[(NVIDIA, 5.0)]), [NVIDIA, INTEL]);
        assert_eq!(best_first(&[INTEL, NVIDIA], &[(INTEL, 5.0)]), [INTEL, NVIDIA]);
        assert_eq!(best_first(&[INTEL, NVIDIA], &[]), [INTEL, NVIDIA], "none did: the usual order");
        assert_eq!(best_first(&[INTEL, NVIDIA, AMD], &[(INTEL, 100.0), (AMD, 120.0)]), [INTEL, AMD, NVIDIA]);
        assert_eq!(best_first(&[], &[]), []);
    }

    #[test]
    fn the_users_pick_comes_first_while_the_pc_has_it() {
        assert_eq!(chosen_first(vec![INTEL, NVIDIA, Encoder::Cpu], Encoder::Cpu), [Encoder::Cpu, INTEL, NVIDIA]);
        assert_eq!(chosen_first(vec![INTEL, Encoder::Cpu], NVIDIA), [INTEL, Encoder::Cpu], "the card was taken out");
    }

    #[test]
    fn a_failed_encoder_goes_behind_the_others() {
        let mut order = vec![NVIDIA, INTEL, Encoder::Cpu];
        put_last(&mut order, NVIDIA);
        assert_eq!(order, [INTEL, Encoder::Cpu, NVIDIA]);
    }
}
