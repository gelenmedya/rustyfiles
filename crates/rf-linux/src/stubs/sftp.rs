    use std::path::Path;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SftpUrl {
        pub host: String,
        pub port: u16,
        pub user: Option<String>,
        pub path: String,
    }

    pub fn is_sftp(p: &Path) -> bool {
        p.to_str().is_some_and(|s| s.len() > 7 && s.as_bytes()[..7].eq_ignore_ascii_case(b"sftp://"))
    }

    impl SftpUrl {
        pub fn parse(_s: &str) -> Option<SftpUrl> { None }
        pub fn user_name(&self) -> String { self.user.clone().unwrap_or_default() }
        pub fn target(&self) -> String { format!("{}@{}:{}", self.user_name(), self.host, self.port) }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Question {
        UnknownKey { target: String, algorithm: String, fingerprint: String },
        Password { target: String, wrong: bool, keys: bool },
    }

    impl Question {
        pub fn encode(&self) -> String { String::new() }
        pub fn decode(_error: &str) -> Option<Question> { None }
    }

    pub fn set_password(_target: &str, _password: String) {}
    pub fn trust(_target: &str, _fingerprint: &str) -> std::io::Result<()> { Ok(()) }
    pub fn list(_url: &str) -> std::io::Result<Vec<rf_core::Entry>> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "SFTP is not implemented on Linux yet"))
    }
