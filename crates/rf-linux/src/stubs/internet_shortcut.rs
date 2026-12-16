    use std::path::Path;
    #[derive(Debug, Clone, Default)]
    pub struct InternetShortcut {
        pub url: String,
    }
    pub fn read(path: &Path) -> Result<InternetShortcut, String> {
        let txt = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        for line in txt.lines() {
            if let Some(u) = line.trim().strip_prefix("URL=") {
                return Ok(InternetShortcut { url: u.trim().to_string() });
            }
        }
        Ok(InternetShortcut::default())
    }
    pub fn save(path: &Path, _shortcut: &InternetShortcut, url: &str) -> Result<InternetShortcut, String> {
        std::fs::write(path, format!("[InternetShortcut]\nURL={url}\n")).map_err(|e| e.to_string())?;
        Ok(InternetShortcut { url: url.to_string() })
    }
