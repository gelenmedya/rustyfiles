//! Which encoder a video conversion runs on (issue 7741's follow-up: a laptop with an RTX 4080 converted to AV1 on its Intel card, seven times as
//! slowly). With the setting on, the cards that encode the format are each given a short clip before the first conversion to it, the
//! faster one is taken (`rf_convert::encoder::best_first`) and the speeds are kept; a PC with one such card has nothing to test. With
//! it off, the card chosen in Settings comes first. Either way the others stand behind it, the CPU last.
//!
//! The test is run again when a card or a driver changes, and for an encoder that failed at a conversion. Each card gets
//! [`TEST_LIMIT`]; one that was not done by then (a card that sleeps can take long to start once) is tried again another time.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use rf_convert::VideoTarget;
use rf_convert::encoder::Encoder;

use crate::settings::Settings;

/// What the settings say about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    manual: bool,
    chosen: BTreeMap<String, String>,
}

impl Choice {
    pub fn of(s: &Settings) -> Self {
        Self { manual: s.video_converter_manual, chosen: s.video_converters.clone() }
    }

    /// The encoder chosen by hand for `target`; none while rustyfiles chooses.
    pub fn by_hand(&self, target: VideoTarget) -> Option<Encoder> {
        if self.manual { self.chosen.get(target.key()).and_then(|k| Encoder::of_key(k)) } else { None }
    }
}

/// Elsewhere there is one way to encode (ffmpeg's).
#[cfg(not(windows))]
pub fn order(_target: VideoTarget, _choice: &Choice, _cancel: &AtomicBool, _slow: &dyn Fn()) -> Option<Vec<Encoder>> {
    Some(vec![Encoder::Windows])
}

#[cfg(not(windows))]
pub fn forget(_target: VideoTarget, _encoder: Encoder) {}

#[cfg(windows)]
pub use pc::*;

#[cfg(windows)]
mod pc {
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use rf_convert::encoder::{ENCODED, best_first, chosen_first};
    use rf_win::video_encoders::PcEncoders;

    use super::*;
    use crate::convert_video::{Line, run_helper};

    /// How long a card may take for the test, its start included.
    const TEST_LIMIT: Duration = Duration::from_secs(10);
    /// A test that takes longer than this is told to the user.
    const SAID_AFTER: Duration = Duration::from_secs(3);
    /// How many times a card that did not get through the test is given another one.
    const TRIES: u32 = 3;

    /// The test results, kept in a file of their own: they are this PC's and can be made again, so no backup of the settings has them.
    #[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
    #[serde(default)]
    struct Kept {
        /// The cards and drivers they are of (`PcEncoders::signature`).
        pc: String,
        formats: BTreeMap<String, Tested>,
    }

    #[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
    #[serde(default)]
    struct Tested {
        /// Pictures a second, by the encoder's key.
        speeds: BTreeMap<String, f64>,
        /// How often the test was run with a card not getting through it.
        tries: u32,
    }

    impl Tested {
        fn speeds(&self) -> Vec<(Encoder, f64)> {
            self.speeds.iter().filter_map(|(k, v)| Some((Encoder::of_key(k)?, *v))).collect()
        }

        /// The cards still to be tested.
        fn missing(&self, cards: &[Encoder]) -> Vec<Encoder> {
            if self.tries >= TRIES {
                return Vec::new();
            }
            cards.iter().copied().filter(|c| !self.speeds.contains_key(&c.key())).collect()
        }
    }

    /// One reader, tester or writer of the results at a time.
    static KEPT: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn file() -> Option<PathBuf> {
        crate::settings::local_data_dir().map(|d| d.join("video-encoders.json"))
    }

    fn read(signature: &str) -> Kept {
        let kept: Option<Kept> = file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok());
        kept.filter(|k| k.pc == signature).unwrap_or_else(|| Kept { pc: signature.to_string(), ..Kept::default() })
    }

    fn write(kept: &Kept) {
        *SEEN.lock() = Some(kept.clone());
        let Some(file) = file() else { return };
        let done = serde_json::to_vec_pretty(kept).map_err(anyhow::Error::from).and_then(|b| {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            Ok(std::fs::write(&file, b)?)
        });
        if let Err(e) = done {
            log::warn!("the video encoders' test results are not kept: {e:#}");
        }
    }

    /// The order to try the encoders in for a conversion to `target`, tested first when that is due (`slow` is called once when it
    /// takes a while). `None`: stopped.
    pub fn order(target: VideoTarget, choice: &Choice, cancel: &AtomicBool, slow: &dyn Fn()) -> Option<Vec<Encoder>> {
        if !ENCODED.contains(&target) {
            return Some(vec![Encoder::Windows]);
        }
        let pc = rf_win::video_encoders::ask();
        let cards = pc.cards_for(target);
        let by_hand = choice.by_hand(target);
        let tested = if by_hand.is_none() && cards.len() > 1 {
            tested(target, &pc, &cards, cancel, slow)?
        } else {
            let _one = KEPT.lock();
            read(&pc.signature()).formats.remove(target.key()).unwrap_or_default()
        };
        Some(plan(&pc, target, &tested.speeds(), by_hand))
    }

    /// The order from what is known: `speeds` of the test, `by_hand` the user's own pick.
    fn plan(pc: &PcEncoders, target: VideoTarget, speeds: &[(Encoder, f64)], by_hand: Option<Encoder>) -> Vec<Encoder> {
        let cards = pc.cards_for(target);
        // (no card encodes it: Windows finds what there is, and says why not)
        if cards.is_empty() {
            return vec![Encoder::Windows];
        }
        // (one card, and the program runs on it: it is what Windows takes)
        let mut order = if by_hand.is_none() && cards.len() == 1 && pc.cards.first().is_some_and(|c| c.encoder == cards[0]) {
            vec![Encoder::Windows]
        } else {
            best_first(&cards, speeds)
        };
        if pc.cpu_for(target) {
            order.push(Encoder::Cpu);
        }
        match by_hand {
            Some(e) => chosen_first(order, e),
            None => order,
        }
    }

    /// The test results for `target`, with the cards that have none tested now.
    fn tested(target: VideoTarget, pc: &PcEncoders, cards: &[Encoder], cancel: &AtomicBool, slow: &dyn Fn()) -> Option<Tested> {
        let begun = Instant::now();
        let said = Cell::new(false);
        let tick = || {
            if !said.get() && begun.elapsed() > SAID_AFTER {
                said.set(true);
                slow();
            }
        };
        // (another selection may be at the test: its results do for this one too)
        let _one = loop {
            if let Some(lock) = KEPT.try_lock_for(Duration::from_millis(100)) {
                break lock;
            }
            tick();
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
        };
        let mut kept = read(&pc.signature());
        let tested = kept.formats.entry(target.key().to_string()).or_default();
        let missing = tested.missing(cards);
        if missing.is_empty() {
            return Some(tested.clone());
        }
        let mut through = true;
        for card in missing {
            match speed(card, target, cancel, &tick) {
                Ok(v) => {
                    log::info!("video encoder {} does {v:.0} pictures a second as {}", card.key(), target.key());
                    tested.speeds.insert(card.key(), v);
                }
                Err(e) if e.downcast_ref::<crate::convert_video::Cancelled>().is_some() => return None,
                Err(e) => {
                    log::warn!("video encoder {} did not get through the test as {}: {e:#}", card.key(), target.key());
                    through = false;
                }
            }
        }
        tested.tries = if through { 0 } else { tested.tries + 1 };
        let tested = tested.clone();
        write(&kept);
        Some(tested)
    }

    /// One card's test, in a helper process of its own.
    fn speed(card: Encoder, target: VideoTarget, cancel: &AtomicBool, tick: &dyn Fn()) -> anyhow::Result<f64> {
        let dest = rf_convert::video::reserve_new(&std::env::temp_dir(), "rustyfiles-encoder-test.mp4")?;
        let args = vec![crate::convert_video_helper::TEST.to_string(), card.key(), target.key().to_string(), dest.to_string_lossy().into_owned()];
        let mut speed = None;
        let r = run_helper(args, cancel, TEST_LIMIT, Some(TEST_LIMIT), tick, &mut |line| {
            if let Line::Speed(v) = line {
                speed = Some(v);
            }
        });
        let _ = std::fs::remove_file(&dest);
        r?;
        speed.ok_or_else(|| anyhow::anyhow!("the test said no speed"))
    }

    /// `encoder` failed at a conversion another one could do: its result does not count any more, and it is tested again.
    pub fn forget(target: VideoTarget, encoder: Encoder) {
        let _one = KEPT.lock();
        let mut kept = read(&rf_win::video_encoders::ask().signature());
        if let Some(t) = kept.formats.get_mut(target.key())
            && t.speeds.remove(&encoder.key()).is_some()
        {
            t.tries = 0;
            write(&kept);
        }
    }

    /// What Settings shows: the encoders of this PC, whether each card has hardware for each format, and what rustyfiles would take.
    #[derive(Clone, Debug)]
    pub struct Table {
        pub pc: PcEncoders,
        pub hardware: Vec<[Option<bool>; 3]>,
        pub best: [Option<Encoder>; 3],
    }

    /// The part of [`Table`] that stays the same while the program runs.
    static CARDS: OnceLock<(PcEncoders, Vec<[Option<bool>; 3]>)> = OnceLock::new();
    /// The results as last read or written, for [`table`], which must not wait for the disk.
    static SEEN: parking_lot::Mutex<Option<Kept>> = parking_lot::Mutex::new(None);

    /// `None` until [`look`] has been through.
    pub fn table() -> Option<Table> {
        let (pc, hardware) = CARDS.get()?;
        let seen = SEEN.lock();
        let best = ENCODED.map(|t| {
            let speeds = seen.as_ref().and_then(|k| k.formats.get(t.key())).map(Tested::speeds).unwrap_or_default();
            best_first(&pc.cards_for(t), &speeds).first().copied().or_else(|| pc.cpu_for(t).then_some(Encoder::Cpu))
        });
        Some(Table { pc: pc.clone(), hardware: hardware.clone(), best })
    }

    /// Finds [`table`] out (a card that sleeps is woken for it): off the interface thread, once.
    pub fn look() {
        let (pc, _) = CARDS.get_or_init(|| {
            let pc = rf_win::video_encoders::ask();
            let hardware = pc.cards.iter().map(|c| rf_win::video_encoders::has_encoding_hardware(c.encoder)).collect();
            (pc, hardware)
        });
        let _one = KEPT.lock();
        *SEEN.lock() = Some(read(&pc.signature()));
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use rf_win::video_encoders::Card;

        const INTEL: Encoder = Encoder::Card { vendor: 0x8086, device: 1, nth: 0 };
        const NVIDIA: Encoder = Encoder::Card { vendor: 0x10de, device: 2, nth: 0 };

        fn pc(cards: &[(Encoder, [bool; 3])], cpu: [bool; 3]) -> PcEncoders {
            let cards = cards.iter().map(|(e, encodes)| Card { encoder: *e, name: "card".into(), vendor: 0, driver: "1".into(), encodes: *encodes }).collect();
            PcEncoders { cards, cpu, cpu_name: "processor".into() }
        }

        #[test]
        fn a_pc_with_one_card_converts_as_before_with_the_cpu_behind_it() {
            let one = pc(&[(INTEL, [true, true, false])], [true, false, false]);
            assert_eq!(plan(&one, VideoTarget::Mp4H264, &[], None), [Encoder::Windows, Encoder::Cpu]);
            assert_eq!(plan(&one, VideoTarget::Mp4Hevc, &[], None), [Encoder::Windows]);
            assert_eq!(plan(&one, VideoTarget::Mp4Av1, &[], None), [Encoder::Windows], "no encoder: Windows says so");
            assert_eq!(plan(&one, VideoTarget::Mp4H264, &[], Some(Encoder::Cpu)), [Encoder::Cpu, INTEL]);
        }

        #[test]
        fn the_one_card_that_encodes_a_format_is_named_when_the_program_runs_on_another() {
            let two = pc(&[(INTEL, [true, true, false]), (NVIDIA, [true; 3])], [true, true, false]);
            assert_eq!(plan(&two, VideoTarget::Mp4Av1, &[], None), [NVIDIA]);
        }

        #[test]
        fn the_faster_card_is_taken_and_the_users_pick_before_it() {
            let two = pc(&[(INTEL, [true; 3]), (NVIDIA, [true; 3])], [true, true, false]);
            let speeds = [(INTEL, 13.0), (NVIDIA, 90.0)];
            assert_eq!(plan(&two, VideoTarget::Mp4Av1, &speeds, None), [NVIDIA, INTEL]);
            assert_eq!(plan(&two, VideoTarget::Mp4H264, &speeds, None), [NVIDIA, INTEL, Encoder::Cpu]);
            assert_eq!(plan(&two, VideoTarget::Mp4H264, &speeds, Some(INTEL)), [INTEL, NVIDIA, Encoder::Cpu]);
        }

        #[test]
        fn a_card_that_did_not_get_through_is_tested_again_but_not_for_ever() {
            let mut t = Tested::default();
            assert_eq!(t.missing(&[INTEL, NVIDIA]), [INTEL, NVIDIA]);
            t.speeds.insert(INTEL.key(), 100.0);
            t.tries = 1;
            assert_eq!(t.missing(&[INTEL, NVIDIA]), [NVIDIA]);
            t.tries = TRIES;
            assert!(t.missing(&[INTEL, NVIDIA]).is_empty());
        }

        #[test]
        fn the_choice_by_hand_counts_only_while_rustyfiles_does_not_choose() {
            let mut s = Settings::default();
            s.video_converters.insert("av1".into(), INTEL.key());
            assert_eq!(Choice::of(&s).by_hand(VideoTarget::Mp4Av1), None);
            s.video_converter_manual = true;
            assert_eq!(Choice::of(&s).by_hand(VideoTarget::Mp4Av1), Some(INTEL));
            assert_eq!(Choice::of(&s).by_hand(VideoTarget::Mp4Hevc), None, "nothing chosen for it");
        }
    }
}
