//! The presets that come with the program (issue 4728): the files of `assets/presets`, the same a preset file has. Looking at the
//! list writes nothing; one the user wants to see is put into a file of its own and goes the way of any other file.

use std::path::PathBuf;
use std::sync::LazyLock;

use anyhow::Result;
use rf_core::preset::Preset;

use super::Places;
use super::files::{self, ThemeFrom};
use crate::t;

/// One preset of the program, by the name of its folder.
pub(crate) struct Made {
    pub key: &'static str,
    json: &'static str,
    /// The files of its theme.
    pub theme: &'static [(&'static str, &'static [u8])],
}

macro_rules! made {
    ($key:literal) => {
        Made { key: $key, json: include_str!(concat!("../../assets/presets/", $key, "/preset.json")), theme: &[] }
    };
    ($key:literal, $theme:literal: $($file:literal),+) => {
        Made {
            key: $key,
            json: include_str!(concat!("../../assets/presets/", $key, "/preset.json")),
            theme: &[$(($file, include_bytes!(concat!("../../assets/presets/", $key, "/themes/", $theme, "/", $file)))),+],
        }
    };
}

/// In the order of the list.
pub(crate) static ALL: [Made; 6] = [
    made!("minimal", "Minimal": "theme.toml", "icons/folder.svg"),
    made!("like-explorer"),
    made!("two-panes", "Compact-Grey": "theme.toml"),
    made!("darkroom", "Darkroom": "theme.toml", "icons/folder.svg"),
    made!("hacker", "Teletype": "theme.toml", "icons/folder.svg"),
    made!("tarn", "Tarn": "theme.toml"),
];

/// The presets of [`ALL`], read once.
pub(crate) static PRESETS: LazyLock<Vec<(&'static Made, Preset)>> = LazyLock::new(|| ALL.iter().filter_map(|m| Some((m, Preset::parse(m.json).ok()?))).collect());

impl Made {
    /// What it is for, in the user's language (the file has it in English).
    pub(crate) fn about(&self) -> &'static str {
        match self.key {
            "minimal" => t!("Yalnızca dosyalarınız, adlarıyla bir kenar çubuğu ve tek ince çubuk. Windows nasılsa öyle: açık ya da koyu."),
            "like-explorer" => t!("Windows 11'deki Dosya Gezgini'nin düzeni, boyutları ve sütunları."),
            "two-panes" => t!("Yeni sekmeler yan yana iki klasörle açılır; her birinin kendi adres çubuğu ve araması vardır, komut çubuğu yoktur. Düz griler, küçük yazı ve sığabildiği kadar çok satır."),
            "darkroom" => t!("Siyah ve nötr griler, büyük küçük resimler ve önizleme bölmesi. Resim ve videolara bakmak için."),
            "hacker" => t!("Koyu yeşilimsi gri üzerinde adaçayı yeşili, sabit genişlikli yazı tipi, klasör ağacı ve sekmelerde tam yollar."),
            "tarn" => t!("Sakin koyu mavi, daha yüksek satırlar ve daha büyük yazı."),
            _ => "",
        }
    }

    /// Writes it to its file, where it is looked at and put on from. Not on the interface thread.
    pub(crate) fn file(&self, places: &Places) -> Result<PathBuf> {
        let dir = places.presets.join("ready");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(files::file_name(self.key));
        files::write(&file, &Preset::parse(self.json)?, &[], ThemeFrom::Made(self.theme))?;
        Ok(file)
    }
}
