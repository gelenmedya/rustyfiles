//! The picture converter's options: what the convert window (`convert_window`) can be told, and the ones kept as a format's defaults,
//! which a plain click on that format uses.
//!
//! WHY the boxes: the dialog before that window offered six qualities, five longest sides and a white background, so a JPEG at 82, a
//! picture 1600 px wide or one on black could not be asked for. The offered sides and backgrounds only fill their box: what the box
//! says is what is used.
//!
//! WHY the kept ones are values (`Settings::convert_pictures`): they were the places of the chosen buttons in that dialog's rows
//! (`Settings::convert_defaults`), which cannot say 82, and would mean something else once a row gets another button. A record kept
//! that way is still read (see [`old_rows`]) and is written as values the next time defaults are kept for its format.

use gpui::{App, SharedString};
use rf_convert::{Metadata, PictureFormat, PictureOptions};

use crate::settings::Settings;
use crate::t;

/// The options kept for `format`, `None` when none are.
pub(crate) fn kept(cx: &App, format: PictureFormat) -> Option<PictureOptions> {
    kept_in(cx.global::<Settings>(), format)
}

fn kept_in(s: &Settings, format: PictureFormat) -> Option<PictureOptions> {
    match s.convert_pictures.get(format.label()) {
        Some(o) => Some(sound(*o, format)),
        None => s.convert_defaults.get(&old_key(format)).and_then(|v| old_rows(format, v)),
    }
}

/// The options with what no dialog could have kept put right: the settings file can be edited by hand.
fn sound(o: PictureOptions, format: PictureFormat) -> PictureOptions {
    PictureOptions { quality: o.quality.clamp(1, 100), max_side: o.max_side.filter(|s| *s > 0).map(|s| s.min(longest(format))), ..o }
}

pub(crate) fn keep_in(s: &mut Settings, format: PictureFormat, options: PictureOptions) {
    forget_in(s, format);
    s.convert_pictures.insert(format.label().to_string(), options);
}

/// Forgets the options kept for `format`, an old record of them too: it would come back in their place.
pub(crate) fn forget_in(s: &mut Settings, format: PictureFormat) {
    s.convert_pictures.remove(format.label());
    s.convert_defaults.remove(&old_key(format));
}

/// Where a format's old record is. The ICO key is its own: rows kept under "picture:ICO" name the longest sides of before issue
/// 2947 (4000 and down) and would read as icon sizes at the same places.
fn old_key(format: PictureFormat) -> String {
    if format == PictureFormat::Ico { "picture:ICO:icon".to_string() } else { format!("picture:{}", format.label()) }
}

/// An old record: the places of the quality, the longest side (0: the picture's own size), the notes and the frames in the rows the
/// dialog had. The lists are those rows as they were, not the ones offered now: they must not change.
fn old_rows(format: PictureFormat, rows: &[usize]) -> Option<PictureOptions> {
    let &[quality, side, metadata, frames] = rows else { return None };
    let sides: &[u32] = if format == PictureFormat::Ico { &[256, 128, 64, 48, 32, 24, 16] } else { &[4000, 2560, 1920, 1280, 800] };
    Some(PictureOptions {
        quality: [60, 75, 85, 90, 95, 100].get(quality).copied().unwrap_or(90),
        max_side: side.checked_sub(1).and_then(|i| sides.get(i)).copied(),
        metadata: METADATA.get(metadata).copied().unwrap_or_default(),
        first_frame_only: frames == 1,
        ..Default::default()
    })
}

/// The row of the camera's notes, in its order.
pub(crate) const METADATA: [Metadata; 3] = [Metadata::Remove, Metadata::KeepWithoutLocation, Metadata::Keep];

/// The largest longest side that can be typed: what an icon file can hold (issue 2947), else what a JPEG can.
pub(crate) fn longest(format: PictureFormat) -> u32 {
    if format == PictureFormat::Ico { 256 } else { 65_535 }
}

/// An option with a box to type in.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Row {
    Quality,
    Side,
    Background,
}

impl Row {
    pub(crate) const ALL: [Row; 3] = [Row::Quality, Row::Side, Row::Background];

    /// Whether it means something for `format`.
    pub(crate) fn counts(self, format: PictureFormat) -> bool {
        match self {
            Row::Quality => format.lossy(),
            Row::Side => true,
            Row::Background => !format.keeps_transparency(),
        }
    }

    pub(crate) fn label(self, format: PictureFormat) -> &'static str {
        match self {
            // (WebP: a quality of 100 is the lossless file)
            Row::Quality if format == PictureFormat::Webp => t!("Kalite (WebP'de 100: kayıpsız)"),
            Row::Quality => t!("Kalite"),
            Row::Side => t!("En uzun kenar"),
            Row::Background => t!("Arka plan"),
        }
    }

    /// What is offered beside the box: a label and what it puts into the box. (The quality has a slider.)
    pub(crate) fn picks(self, format: PictureFormat) -> Vec<(SharedString, String)> {
        match self {
            Row::Quality => Vec::new(),
            Row::Side => {
                let sides: &[u32] = if format == PictureFormat::Ico { &[256, 128, 64, 48, 32, 24, 16] } else { &[4000, 2560, 1920, 1280, 800] };
                std::iter::once((t!("Asıl boyut").into(), String::new())).chain(sides.iter().map(|s| (format!("{s} px").into(), s.to_string()))).collect()
            }
            Row::Background => vec![(t!("Beyaz").into(), "#FFFFFF".to_string()), (t!("Siyah").into(), "#000000".to_string())],
        }
    }

    /// The box's text for `options`.
    pub(crate) fn text(self, options: &PictureOptions) -> String {
        match self {
            Row::Quality => options.quality.to_string(),
            Row::Side => options.max_side.map(|s| s.to_string()).unwrap_or_default(),
            Row::Background => {
                let [r, g, b] = options.background;
                rf_win::accent::to_hex(u32::from_be_bytes([0, r, g, b]))
            }
        }
    }

    /// Puts what the box says into `options`, or says what is wrong with it.
    pub(crate) fn read(self, text: &str, format: PictureFormat, options: &mut PictureOptions) -> Result<(), String> {
        let text = text.trim();
        match self {
            Row::Quality => {
                let quality = text.parse::<u8>().ok().filter(|q| (1..=100).contains(q));
                options.quality = quality.ok_or_else(|| t!("1 ile 100 arasında bir sayı girin").to_string())?;
            }
            Row::Side if text.is_empty() => options.max_side = None,
            Row::Side => {
                let max = longest(format);
                let side = text.strip_suffix("px").unwrap_or(text).trim_end().parse::<u32>().ok().filter(|s| (1..=max).contains(s));
                options.max_side = Some(side.ok_or_else(|| t!("1 ile {max} arasında bir sayı girin ya da boş bırakın").replace("{max}", &max.to_string()))?);
            }
            Row::Background => {
                let color = rf_win::accent::parse_hex(text).ok_or_else(|| t!("Rengi #RRGGBB biçiminde yazın, örneğin #F7630C.").to_string())?;
                let [_, r, g, b] = color.to_be_bytes();
                options.background = [r, g, b];
            }
        }
        Ok(())
    }

    /// Which of [`Self::picks`] says the same as the box ("fff" is White too), if one does.
    pub(crate) fn picked(self, text: &str, format: PictureFormat) -> Option<usize> {
        let value = |text: &str| {
            let mut o = PictureOptions::default();
            self.read(text, format, &mut o).ok().map(|()| o)
        };
        let typed = value(text)?;
        self.picks(format).iter().position(|(_, pick)| value(pick) == Some(typed))
    }
}

#[cfg(test)]
mod tests {
    // named one by one: `super::*` would bring in GPUI's `test` attribute
    use super::{Row, forget_in, keep_in, kept_in, old_rows};
    use crate::settings::Settings;
    use rf_convert::{Metadata, PictureFormat as F, PictureOptions};

    fn old(key: &str, rows: &[usize]) -> Settings {
        let mut s = Settings::default();
        s.convert_defaults.insert(key.to_string(), rows.to_vec());
        s
    }

    #[test]
    fn defaults_kept_by_their_place_are_read_as_what_they_meant() {
        let of = |f: F, rows: &[usize]| old_rows(f, rows).unwrap();
        assert_eq!(of(F::Png, &[3, 0, 0, 0]), PictureOptions::default(), "the rows as the old dialog opened");
        let small = of(F::Jpeg, &[0, 3, 1, 1]);
        assert_eq!((small.quality, small.max_side), (60, Some(1920)));
        assert_eq!((small.metadata, small.first_frame_only, small.background), (Metadata::KeepWithoutLocation, true, [255; 3]));
        assert_eq!([0, 1, 2, 3, 4, 5].map(|q| of(F::Jpeg, &[q, 0, 0, 0]).quality), [60, 75, 85, 90, 95, 100]);
        assert_eq!([1, 2, 3, 4, 5].map(|s| of(F::Jpeg, &[3, s, 0, 0]).max_side.unwrap()), [4000, 2560, 1920, 1280, 800]);
        assert_eq!([1, 2, 3, 4, 5, 6, 7].map(|s| of(F::Ico, &[3, s, 0, 0]).max_side.unwrap()), [256, 128, 64, 48, 32, 24, 16]);
        assert_eq!(of(F::Png, &[3, 0, 2, 0]).metadata, Metadata::Keep);
        // (a place out of range: the usual quality, the picture's own size, no notes)
        assert_eq!(of(F::Png, &[99, 99, 99, 99]), PictureOptions::default());
        assert_eq!(old_rows(F::Png, &[1, 2]), None, "a record of other rows says nothing");
    }

    #[test]
    fn an_old_record_counts_until_new_defaults_are_kept_or_it_is_reset() {
        let mut s = old("picture:JPEG", &[1, 4, 0, 0]);
        assert_eq!(kept_in(&s, F::Jpeg).map(|o| (o.quality, o.max_side)), Some((75, Some(1280))));
        assert_eq!(kept_in(&s, F::Png), None, "another format's");
        let own = PictureOptions { quality: 82, max_side: Some(1600), background: [0; 3], ..Default::default() };
        keep_in(&mut s, F::Jpeg, own);
        assert_eq!(kept_in(&s, F::Jpeg), Some(own));
        assert!(s.convert_defaults.is_empty(), "the old record is gone, or a reset would bring it back");
        forget_in(&mut s, F::Jpeg);
        assert_eq!(kept_in(&s, F::Jpeg), None);
        let mut s = old("picture:JPEG", &[1, 4, 0, 0]);
        forget_in(&mut s, F::Jpeg);
        assert_eq!(kept_in(&s, F::Jpeg), None);
        // the record of before issue 2947 has 4000 px where the icon's has 256
        assert_eq!(kept_in(&old("picture:ICO", &[3, 1, 0, 0]), F::Ico), None);
        assert_eq!(kept_in(&old("picture:ICO:icon", &[3, 1, 0, 0]), F::Ico).unwrap().max_side, Some(256));
        // the other dialogs' records are not touched
        let mut s = old("audio:MP3", &[1, 0, 0, 0, 0]);
        keep_in(&mut s, F::Jpeg, own);
        assert!(s.convert_defaults.contains_key("audio:MP3"));
    }

    #[test]
    fn kept_defaults_survive_the_settings_file() {
        let mut s = Settings::default();
        let own = PictureOptions { quality: 82, max_side: None, background: [0x20, 0, 0xFF], metadata: Metadata::Keep, first_frame_only: true };
        keep_in(&mut s, F::Jpeg, own);
        keep_in(&mut s, F::Jxl, PictureOptions { max_side: Some(1600), ..own });
        let back = Settings::parse_lenient_pub(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(kept_in(&back, F::Jpeg), Some(own));
        assert_eq!(kept_in(&back, F::Jxl).unwrap().max_side, Some(1600));
    }

    #[test]
    fn a_kept_default_edited_by_hand_is_put_right() {
        let read = |text: &str, f: F| kept_in(&Settings::parse_lenient_pub(text).unwrap(), f).unwrap();
        assert_eq!(read("[convert_pictures.JPEG]\nquality = 70\n", F::Jpeg), PictureOptions { quality: 70, ..Default::default() }, "what is not said is the usual");
        let odd = read("[convert_pictures.JPEG]\nquality = 0\nmax_side = 0\n", F::Jpeg);
        assert_eq!((odd.quality, odd.max_side), (1, None));
        let odd = read("[convert_pictures.ICO]\nquality = 200\nmax_side = 4000\n", F::Ico);
        assert_eq!((odd.quality, odd.max_side), (100, Some(256)));
        let odd = read("[convert_pictures.JPEG]\nquality = 1000\nmax_side = 1600\n", F::Jpeg);
        assert_eq!((odd.quality, odd.max_side), (90, Some(1600)), "a value that cannot be read does not take the others with it");
    }

    #[test]
    fn each_format_is_asked_only_what_it_can_use() {
        let of = |f: F| Row::ALL.map(|r| r.counts(f));
        assert_eq!([of(F::Jpeg), of(F::Webp), of(F::Bmp), of(F::Ico)], [[true; 3], [true, true, false], [false, true, true], [false, true, false]]);
    }

    #[test]
    fn a_box_is_read_or_refused() {
        let read = |row: Row, f: F, text: &str| {
            let mut o = PictureOptions::default();
            row.read(text, f, &mut o).ok().map(|()| o)
        };
        let quality = |t: &str| read(Row::Quality, F::Jpeg, t).map(|o| o.quality);
        assert_eq!([quality("1"), quality(" 82 "), quality("100")], [Some(1), Some(82), Some(100)]);
        assert_eq!([quality(""), quality("0"), quality("101"), quality("300"), quality("8,5"), quality("-5")], [None; 6]);
        let side = |f: F, t: &str| read(Row::Side, f, t).map(|o| o.max_side);
        assert_eq!([side(F::Jpeg, ""), side(F::Jpeg, "1600"), side(F::Jpeg, "1600 px")], [Some(None), Some(Some(1600)), Some(Some(1600))]);
        assert_eq!([side(F::Jpeg, "65535"), side(F::Ico, "100")], [Some(Some(65_535)), Some(Some(100))]);
        assert_eq!([side(F::Jpeg, "0"), side(F::Jpeg, "65536"), side(F::Jpeg, "wide"), side(F::Ico, "257")], [None; 4]);
        let background = |t: &str| read(Row::Background, F::Jpeg, t).map(|o| o.background);
        assert_eq!([background("#102030"), background("fff")], [Some([0x10, 0x20, 0x30]), Some([255; 3])]);
        assert_eq!([background(""), background("black")], [None; 2]);
    }

    #[test]
    fn an_offered_value_is_chosen_when_the_box_says_the_same() {
        for f in F::ALL {
            for row in [Row::Side, Row::Background] {
                for (i, (_, text)) in row.picks(f).iter().enumerate() {
                    assert_eq!(row.picked(text, f), Some(i), "{f:?} {row:?} {text}");
                }
                // the window opens with the usual options, and each is one of the offered
                assert!(row.picked(&row.text(&PictureOptions::default()), f).is_some(), "{f:?} {row:?}");
            }
        }
        assert_eq!(Row::Side.picked("1600", F::Jpeg), None);
        assert_eq!(Row::Background.picked("000", F::Jpeg), Some(1));
        let own = PictureOptions { quality: 82, max_side: Some(1600), background: [0x10, 0x20, 0x30], ..Default::default() };
        assert_eq!([Row::Quality, Row::Side, Row::Background].map(|r| r.text(&own)), ["82", "1600", "#102030"]);
    }
}
