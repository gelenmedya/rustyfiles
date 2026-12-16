    use std::path::{Path, PathBuf};
    use rf_convert::{AudioFormat, AudioOptions};

    pub fn convert_file(
        _source: &Path,
        _format: AudioFormat,
        _options: &AudioOptions,
        _on_dest: &dyn Fn(&Path),
        _progress: &mut dyn FnMut(f32),
        _cancel: &dyn Fn() -> bool,
    ) -> anyhow::Result<Option<PathBuf>> {
        anyhow::bail!("audio conversion is not implemented on Linux yet")
    }
