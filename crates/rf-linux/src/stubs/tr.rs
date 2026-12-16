    pub fn set_translator(_f: fn(&'static str) -> &'static str) {}
    pub fn tr(text: &'static str) -> &'static str { text }
