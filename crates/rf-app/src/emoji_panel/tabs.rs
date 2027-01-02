//! Text choices keep their exact spacing and punctuation when pasted.

use rf_win::shellhost::input_panel::View;
use rf_win::winkey::{ClipKey, PanelMode};
use super::grid::{Grid, Layout, SEARCH};
use super::text_data::{FACES, SYMBOLS};
use crate::t;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab { Favorites, Emoji, Kaomoji, Symbols, Clipboard }

impl Tab {
    pub const ALL: [Self; 5] = [Self::Favorites, Self::Emoji, Self::Kaomoji, Self::Symbols, Self::Clipboard];

    /// The tab a shortcut opens. Voice typing has no tab of ours: it is asked of Windows and never opens this panel.
    pub fn shortcut(view: View) -> Option<Self> {
        match view {
            View::Emoji => Some(Self::Emoji),
            View::Dictation => None,
            View::Clipboard => Some(Self::Clipboard),
        }
    }

    pub fn mode(self) -> PanelMode {
        match self {
            Self::Emoji => PanelMode::Search,
            Self::Clipboard => PanelMode::Clipboard,
            _ => PanelMode::Browse,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Favorites => t!("Sık kullanılanlar"),
            Self::Emoji => t!("Emoji"),
            Self::Kaomoji => t!("Kaomoji"),
            Self::Symbols => t!("Semboller"),
            Self::Clipboard => t!("Pano"),
        }
    }

    pub fn step(self, key: ClipKey, rtl: bool) -> Self {
        let i = self as usize;
        match key {
            ClipKey::Home => Self::Favorites,
            ClipKey::End => Self::Clipboard,
            ClipKey::Left | ClipKey::Right if (key == ClipKey::Left) != rtl => Self::ALL[(i + 4) % 5],
            ClipKey::Left | ClipKey::Right => Self::ALL[(i + 1) % 5],
            _ => self,
        }
    }
}

pub(super) struct TextGrid {
    pub grid: Grid,
    pub items: Vec<String>,
    pub names: Vec<&'static str>,
    pub faces: bool,
}

impl TextGrid {
    /// The favourites as one group; an empty list holds one empty item, which the page shows as a hint.
    pub fn favorites(layout: Layout, list: Vec<String>) -> Self {
        let items = if list.is_empty() { vec![String::new()] } else { list };
        let grid = Grid::sections(Self::fit(layout, true), (0..items.len()).map(|id| (id, 0)), 1).expect("one group");
        Self { grid, items, names: vec![t!("Sık kullanılanlar")], faces: true }
    }

    fn fit(mut layout: Layout, faces: bool) -> Layout {
        // The field's row belongs to the viewport on both text tabs.
        layout.height += SEARCH;
        if faces { layout.cols = (layout.cols / 4).max(1); }
        layout
    }

    pub fn new(layout: Layout, faces: bool) -> Self {
        let names = if faces {
            vec![t!("Mutlu"), t!("Sevgi"), t!("Üzgün"), t!("Kızgın"), t!("Şaşkın"), t!("Hayvanlar"), t!("Hareketler"), t!("Diğer yüzler")]
        } else {
            vec![t!("Noktalama"), t!("Para birimleri"), t!("Matematik"), t!("Oklar"), t!("Sayılar ve harf benzeri"), t!("Latin harfleri"), t!("Yunan harfleri"), t!("Kiril harfleri"), t!("Şekiller"), t!("Diğer semboller")]
        };
        let mut items = Vec::new();
        let mut groups = Vec::new();
        for g in 0..names.len() {
            let first = items.len();
            if faces {
                items.extend(FACES[g].iter().map(|s| s.to_string()));
            } else {
                items.extend(SYMBOLS[g].chars().map(|c| c.to_string()));
            }
            groups.extend((first..items.len()).map(|id| (id, g)));
        }
        let grid = Grid::sections(Self::fit(layout, faces), groups.into_iter(), names.len()).expect("nonempty text groups");
        Self { grid, items, names, faces }
    }

    pub fn resize(&mut self, layout: Layout) {
        self.grid.resize(Self::fit(layout, self.faces));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_win::cliphist::caret::{Anchor, AnchorKind};

    #[test]
    fn tabs_wrap_and_mirror() {
        for tab in Tab::ALL {
            assert_eq!(tab.step(ClipKey::Right, false).step(ClipKey::Right, true), tab);
        }
        assert_eq!(Tab::Favorites.step(ClipKey::Left, false), Tab::Clipboard);
        assert_eq!(Tab::Clipboard.step(ClipKey::Right, false), Tab::Favorites);
    }

    #[test]
    fn literal_text_survives_resize_and_short_groups_are_reachable() {
        let a = Anchor { rect: (0, 0, 1, 2), kind: AnchorKind::Caret };
        let fit = |w| Layout::at(&a, 1., (0, 0, w, 900)).unwrap();
        for faces in [false, true] {
            let mut t = TextGrid::new(fit(360), faces);
            assert_eq!(t.items.len(), if faces { 810 } else { 2095 });
            assert_eq!(t.items.iter().collect::<std::collections::HashSet<_>>().len(), t.items.len());
            assert_eq!(t.grid.layout.viewport(), 304.);
            assert_eq!(t.grid.layout.cols, if faces { 2 } else { 8 });
            for i in 0..t.names.len() {
                t.grid.jump(i);
                assert_eq!(t.grid.active(), i);
            }
            let item = if faces { r"¯\_(ツ)_/¯" } else { "₺" };
            t.grid.selected = t.items.iter().position(|s| s == item).unwrap();
            t.resize(fit(210));
            assert_eq!(t.grid.layout.cols, if faces { 1 } else { 4 });
            assert_eq!(t.items[t.grid.selected], item);
            if faces {
                assert!(t.items.iter().any(|s| s == "(╯°□°)╯︵ ┻━┻"));
            }
        }
    }
}
