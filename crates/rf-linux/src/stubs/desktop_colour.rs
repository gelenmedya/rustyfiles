    use std::path::Path;

    pub const COLOUR_FILE: &str = "desktop-colour.txt";
    pub const ORIGINAL_FILE: &str = "desktop-colour-original.txt";

    pub fn format(rgb: (u8, u8, u8)) -> String {
        format!("{} {} {}", rgb.0, rgb.1, rgb.2)
    }

    pub fn parse(s: &str) -> Option<(u8, u8, u8)> {
        let mut it = s.split_whitespace().map(|p| p.parse::<u8>().ok());
        let rgb = (it.next()??, it.next()??, it.next()??);
        it.next().is_none().then_some(rgb)
    }

    pub fn average(bgra: &[u8]) -> Option<(u8, u8, u8)> {
        let pixels = bgra.len() / 4;
        if pixels == 0 {
            return None;
        }
        let step = (pixels / 4096).max(1);
        let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
        for px in bgra.chunks_exact(4).step_by(step) {
            b += px[0] as u64;
            g += px[1] as u64;
            r += px[2] as u64;
            n += 1;
        }
        Some(((r / n) as u8, (g / n) as u8, (b / n) as u8))
    }

    pub fn read_kept(dir: &Path) -> Option<(u8, u8, u8)> {
        parse(&std::fs::read_to_string(dir.join(COLOUR_FILE)).ok()?)
    }

    pub fn paint_session(_rgb: (u8, u8, u8)) -> bool { false }

    pub fn keep(_dir: &Path, _rgb: (u8, u8, u8)) -> bool { false }

    pub fn give_back(_dir: &Path) -> bool { false }
