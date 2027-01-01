use super::{DiskTree, Metric};

#[derive(Debug)]
pub struct ExtensionUsage {
    /// Empty for names without an extension.
    pub extension: String,
    pub bytes: u64,
    pub files: u32,
}

impl DiskTree {
    /// Group the visible subtree without reopening files or building full paths.
    pub fn extension_usage(&self, root: u32, metric: Metric, cancelled: &dyn Fn() -> bool) -> Option<Vec<ExtensionUsage>> {
        let mut groups = std::collections::HashMap::<String, (u64, u32)>::new();
        let mut dirs = vec![root];
        let mut key = String::new();
        while let Some(dir) = dirs.pop() {
            if cancelled() {
                return None;
            }
            for (index, id) in self.children(dir).enumerate() {
                if index % 4096 == 4095 && cancelled() {
                    return None;
                }
                if self.is_dir(id) {
                    dirs.push(id);
                    continue;
                }
                if self.files(id) == 0 {
                    continue;
                }
                let ext = self.name(id).rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map_or("", |(_, ext)| ext);
                key.clear();
                if ext.is_ascii() {
                    key.push_str(ext);
                    key.make_ascii_lowercase();
                } else {
                    key.extend(ext.chars().flat_map(char::to_lowercase));
                }
                // Reuse the buffer for common extensions even across millions of files.
                if let Some((bytes, files)) = groups.get_mut(&key) {
                    *bytes += self.weight(id, metric);
                    *files += 1;
                } else {
                    groups.insert(key.clone(), (self.weight(id, metric), 1));
                }
            }
        }
        let mut rows: Vec<_> = groups.into_iter().map(|(extension, (bytes, files))| ExtensionUsage { extension, bytes, files }).collect();
        rows.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.extension.cmp(&b.extension)));
        Some(rows)
    }
}
