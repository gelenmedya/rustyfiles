    pub fn start(_on_eject: impl Fn(char, std::sync::mpsc::Sender<()>) + Send + 'static) {}
