    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum HotkeyError {
        Invalid,
        Taken,
    }
    impl std::fmt::Display for HotkeyError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{self:?}")
        }
    }
    impl std::error::Error for HotkeyError {}
    pub fn set_handler(_f: impl Fn() + Send + 'static) {}
    pub fn set_second_handler(_f: impl Fn() + Send + 'static) {}
    pub fn set(_keys: Option<&str>) -> Result<(), HotkeyError> { Ok(()) }
    pub fn set_second(_keys: Option<&str>) -> Result<(), HotkeyError> { Ok(()) }
