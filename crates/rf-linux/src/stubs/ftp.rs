    use std::path::Path;
    pub fn is_ftp(p: &Path) -> bool {
        let s = p.to_string_lossy().to_ascii_lowercase();
        s.starts_with("ftp://") || s.starts_with("ftps://")
    }
    pub fn is_remote(p: &Path) -> bool {
        is_ftp(p) || crate::sftp::is_sftp(p)
    }
    pub fn list(_url: &str) -> anyhow::Result<Vec<rf_core::Entry>> { anyhow::bail!("FTP not enabled yet") }
    pub fn download(_url: &str, _dest: &Path) -> anyhow::Result<()> { anyhow::bail!("FTP not enabled yet") }
    pub fn download_into(_url: &str, _is_dir: bool, _dest_dir: &Path) -> std::io::Result<std::path::PathBuf> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FTP not enabled yet"))
    }
    pub fn upload(_src: &Path, _url: &str) -> anyhow::Result<()> { anyhow::bail!("FTP not enabled yet") }
    pub fn upload_tree(_src: &Path, _url: &str) -> anyhow::Result<()> { anyhow::bail!("FTP not enabled yet") }
    pub fn delete(_url: &str, _is_dir: bool) -> anyhow::Result<()> { anyhow::bail!("FTP not enabled yet") }
    pub fn make_dir(_url: &str, _name: &str) -> anyhow::Result<()> { anyhow::bail!("FTP not enabled yet") }
    pub fn rename(_url: &str, _new_name: &str) -> anyhow::Result<()> { anyhow::bail!("FTP not enabled yet") }
    pub fn wininet_message(e: &anyhow::Error) -> String { e.to_string() }
