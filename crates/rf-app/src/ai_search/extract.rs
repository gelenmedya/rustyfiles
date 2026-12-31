//! Read local files on a worker. Keep the source page with each OCR result.
use super::index::{Control, Passage};
use rf_win::{docs, look::pdf::Pdf, ocr, thumbs::Bgra};
use std::{fs, io::Read, path::Path};

pub(super) fn supported(path: &Path) -> bool {
    matches!(extension(path).as_str(), "txt" | "md" | "markdown" | "docx" | "rtf" | "odt" | "png" | "jpg" | "jpeg" | "pdf")
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

fn split(text: &str, page: Option<u32>, out: &mut Vec<Passage>) {
    let mut part = String::new();
    for word in text.split_whitespace() {
        if word.len() > 1200 {
            continue;
        }
        if !part.is_empty() && part.len() + word.len() >= 1200 {
            if out.len() >= 96 {
                return;
            }
            out.push(Passage::new(std::mem::take(&mut part), page));
        }
        if !part.is_empty() {
            part.push(' ');
        }
        part.push_str(word);
    }
    if !part.is_empty() && out.len() < 96 {
        out.push(Passage::new(part, page));
    }
}

pub(super) fn render(pdf: &Pdf, number: u32) -> Option<Bgra> {
    let index = number.checked_sub(1)?;
    let (width, height) = pdf.page_size(index).ok()?;
    let ratio = height / width;
    if !(0.05..=6.0).contains(&ratio) || width <= 0.0 {
        return None;
    }
    pdf.render(index, 1600.min((2400.0 / ratio) as u32)).ok()
}

pub(super) fn read(path: &Path, control: &Control) -> Option<Vec<Passage>> {
    let ext = extension(path);
    let mut parts = Vec::new();
    match ext.as_str() {
        "txt" | "md" | "markdown" => {
            let mut text = String::new();
            fs::File::open(path).ok()?.take(1024 * 1024).read_to_string(&mut text).ok()?;
            split(&text, None, &mut parts);
        }
        "docx" | "rtf" | "odt" => {
            let kind = match ext.as_str() {
                "docx" => docs::Kind::Docx,
                "odt" => docs::Kind::Odf,
                _ => docs::Kind::Rtf,
            };
            let docs::Doc::Markdown(text) = docs::read(path, kind, &str::to_owned).ok()? else { return None };
            split(&text, None, &mut parts);
        }
        "png" | "jpg" | "jpeg" => {
            let mut data = Vec::new();
            fs::File::open(path).ok()?.take(16 << 20).read_to_end(&mut data).ok()?;
            let (width, height) =
                image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format().ok()?.into_dimensions().ok()?;
            if width.saturating_mul(height) > 16_000_000 {
                return None;
            }
            let text = ocr::recognize_encoded(&data).ok()?.all();
            split(&text, Some(1), &mut parts);
        }
        "pdf" => {
            let pdf = Pdf::open(path, None).ok()?;
            for number in 1..=pdf.page_count().min(24) {
                if !control.ready() {
                    return None;
                }
                if let Some(img) = render(&pdf, number)
                    && let Ok(text) = ocr::recognize(&img)
                {
                    split(&text.all(), Some(number), &mut parts);
                }
            }
        }
        _ => return None,
    }
    (!parts.is_empty()).then_some(parts)
}
