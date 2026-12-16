use crate::thumbs::Bgra;

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Word {
    fn distance(&self, x: f32, y: f32) -> f32 {
        let dx = (self.x - x).max(x - (self.x + self.w)).max(0.0);
        let dy = (self.y - y).max(y - (self.y + self.h)).max(0.0);
        (dx * dx + dy * dy).sqrt()
    }
}

pub type At = (usize, usize);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Text {
    pub lines: Vec<Vec<Word>>,
    pub spaced: bool,
}

impl Text {
    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(Vec::is_empty)
    }

    pub fn words(&self) -> impl Iterator<Item = (At, &Word)> {
        self.lines.iter().enumerate().flat_map(|(l, words)| words.iter().enumerate().map(move |(w, word)| ((l, w), word)))
    }

    pub fn bounds(&self) -> Option<(At, At)> {
        let first = self.words().next()?.0;
        let last = self.words().last()?.0;
        Some((first, last))
    }

    pub fn all(&self) -> String {
        self.bounds().map(|(a, b)| self.between(a, b)).unwrap_or_default()
    }

    pub fn between(&self, a: At, b: At) -> String {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        let gap = if self.spaced { " " } else { "" };
        let mut out = Vec::new();
        for (l, words) in self.lines.iter().enumerate().take(to.0 + 1).skip(from.0) {
            let start = if l == from.0 { from.1 } else { 0 };
            let end = if l == to.0 { (to.1 + 1).min(words.len()) } else { words.len() };
            if start < end {
                out.push(words[start..end].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(gap));
            }
        }
        out.join("\r\n")
    }

    pub fn is_between(at: At, a: At, b: At) -> bool {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        from <= at && at <= to
    }

    pub fn word_under(&self, x: f32, y: f32, margin: f32) -> Option<At> {
        self.words().filter(|(_, w)| w.distance(x, y) <= margin).min_by(|a, b| a.1.distance(x, y).total_cmp(&b.1.distance(x, y))).map(|(at, _)| at)
    }

    pub fn nearest(&self, x: f32, y: f32) -> Option<At> {
        let off_line = |words: &[Word]| {
            let top = words.iter().map(|w| w.y).fold(f32::INFINITY, f32::min);
            let bottom = words.iter().map(|w| w.y + w.h).fold(f32::NEG_INFINITY, f32::max);
            (top - y).max(y - bottom).max(0.0)
        };
        let (l, words) = self.lines.iter().enumerate().filter(|(_, w)| !w.is_empty()).min_by(|a, b| off_line(a.1).total_cmp(&off_line(b.1)))?;
        let w = words.iter().enumerate().min_by(|a, b| a.1.distance(x, y).total_cmp(&b.1.distance(x, y)))?.0;
        Some((l, w))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum OcrError {
    NoLanguage,
    Failed(String),
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OcrError::NoLanguage => f.write_str("no OCR language is installed"),
            OcrError::Failed(e) => write!(f, "OCR failed: {e}"),
        }
    }
}

impl std::error::Error for OcrError {}

pub fn recognize(_img: &Bgra) -> Result<Text, OcrError> {
    Err(OcrError::Failed("OCR is not available on Linux".into()))
}

pub fn recognize_encoded(_bytes: &[u8]) -> Result<Text, OcrError> {
    Err(OcrError::Failed("OCR is not available on Linux".into()))
}
