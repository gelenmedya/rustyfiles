    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use rf_convert::{PictureFormat, PictureOptions};
    use crate::convert::Outcome;

    pub struct PdfMade {
        pub path: PathBuf,
        pub skipped: Vec<(PathBuf, String)>,
        pub pages: usize,
    }

    pub struct PagesOutcome {
        pub source: PathBuf,
        pub result: anyhow::Result<Vec<PathBuf>>,
    }

    pub fn pictures_to_pdf(
        _sources: &[PathBuf],
        _options: &PictureOptions,
        _cancel: &AtomicBool,
        _progress: &(dyn Fn(u32, u32, &str) + Sync),
    ) -> anyhow::Result<Option<PdfMade>> {
        anyhow::bail!("document conversion is not implemented on Linux yet")
    }

    pub fn pictures_to_pdfs(
        sources: &[PathBuf],
        _options: &PictureOptions,
        _cancel: &AtomicBool,
        _progress: &(dyn Fn(u32, u32, &str) + Sync),
    ) -> Vec<Outcome> {
        sources.iter().map(|s| Outcome {
            source: s.clone(),
            result: Err(anyhow::anyhow!("document conversion is not implemented on Linux yet")),
        }).collect()
    }

    pub fn pdf_pages(
        sources: &[PathBuf],
        _format: PictureFormat,
        _options: &PictureOptions,
        _dpi: u32,
        _cancel: &AtomicBool,
        _progress: &(dyn Fn(u32, u32, &str) + Sync),
    ) -> Vec<PagesOutcome> {
        sources.iter().map(|s| PagesOutcome {
            source: s.clone(),
            result: Err(anyhow::anyhow!("PDF conversion is not implemented on Linux yet")),
        }).collect()
    }
