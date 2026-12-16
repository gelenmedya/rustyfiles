/// What the work tells its caller.
pub trait Reporter {
    fn progress(&mut self, done: f64) -> bool;
    fn note(&mut self, _what: &str) {}
}

#[derive(Debug)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped")
    }
}

impl std::error::Error for Stopped {}

pub fn run(job: &rf_convert::VideoJob, _rep: &mut dyn Reporter) -> anyhow::Result<()> {
    let _ = job;
    anyhow::bail!("video conversion is not implemented on Linux yet")
}

pub fn wav_header(_rate: u32, _channels: u32, _data: u32) -> [u8; 44] {
    [0u8; 44]
}

pub fn encoders() -> rf_convert::Encoders { rf_convert::Encoders::default() }
pub fn encoders_cached() -> rf_convert::Encoders { rf_convert::Encoders::default() }
pub fn default_options() -> rf_convert::VideoOptions { rf_convert::VideoOptions::default() }
