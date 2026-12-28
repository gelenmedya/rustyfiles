//! A sequence is a display grouping. Every path still refers to a real file.
use std::{collections::{HashMap, HashSet}, path::{Path, PathBuf}, sync::Arc};
use rf_core::{Entry, frames::{self, FrameSet}};

fn ranges(set: &FrameSet) -> (String, String) {
    let range = |a, b| {
        let mut text = set.number_text(a);
        if a != b {
            text.push_str(&format!("-{}", set.number_text(b)));
            if set.step > 1 { text.push_str(&format!("x{}", set.step)); }
        }
        text
    };
    let runs = set.runs();
    let present: Vec<_> = runs.iter().map(|&(a, b)| range(a, b)).collect();
    let gaps: Vec<_> = runs.windows(2).map(|w| range(w[0].1 + set.step, w[1].0 - set.step)).collect();
    (present.join(", "), gaps.join(", "))
}

// The core reports zero padding for 1001. xSTUDIO still needs four places, and a single
// '#' means four places there, so use '@' for one. A template also works without a dot (#3130).
fn xstudio_name(set: &FrameSet, ext: &str, runs: &str) -> String {
    let head = &set.head;
    let width = if set.width > 0 { set.width } else { set.range().0.max(1).ilog10() as usize + 1 };
    if head.ends_with('.') {
        let pad = if width == 1 { "@".to_string() } else { "#".repeat(width) };
        format!("{head}{}{pad}.{ext}", runs.replace(' ', ""))
    } else {
        // The drop handler rejects ranges after the extension. The template alone finds frame9 through frame11.
        format!("{head}{{:0{width}d}}.{ext}")
    }
}

pub type Groups = HashMap<Arc<str>, Group>;

pub struct Group {
    pub label: String,
    pub gaps: String,
    pub xstudio_name: String,
    // Keep exactly the frames that went into the row. Never rescan the disk or fill a gap on a drag (#3130).
    frames: Vec<Arc<str>>,
}

impl Group {
    pub fn at<'a>(groups: &'a Groups, path: &Path) -> Option<&'a Self> {
        groups.get(path.file_name()?.to_str()?)
    }

    pub fn copy_path(&self, path: &Path) -> PathBuf {
        path.with_file_name(&self.label)
    }

    pub fn paths<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        self.frames.iter().map(move |name| path.with_file_name(&**name))
    }
}

pub fn collapse(entries: &[Entry], visible: &mut Vec<u32>) -> Groups {
    let files: Vec<_> = visible.iter().copied().filter(|&i| !entries[i as usize].is_dir()).collect();
    let name = |i: u32| &entries[i as usize].name;
    let mut labels = HashMap::new();
    let mut hidden = HashSet::new();
    for set in frames::sets(files.iter().map(|&i| name(i).as_ref())) {
        let first = name(files[set.frames[0].index]);
        // The core folds extension case. Preserve the real spelling for display, paths and drops.
        let ext = first.rsplit_once('.').unwrap().1;
        let (runs, gaps) = ranges(&set);
        labels.insert(first.clone(), Group {
            label: format!("{}[{runs}].{ext}", set.head),
            gaps,
            xstudio_name: xstudio_name(&set, ext, &runs),
            frames: set.frames.iter().map(|f| name(files[f.index]).clone()).collect(),
        });
        hidden.extend(set.frames[1..].iter().map(|f| files[f.index]));
    }
    visible.retain(|i| !hidden.contains(i));
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sequence_holes_are_not_expanded() {
        let check = |numbers: Vec<i64>| ranges(&FrameSet {
            head: String::new(), ext: "exr".into(), width: 4, step: 1,
            frames: numbers.into_iter().enumerate().map(|(index, number)| frames::Frame { index, number }).collect(),
        });
        assert_eq!(check((1001..=1030).chain(1035..=1090).collect()), ("1001-1030, 1035-1090".into(), "1031-1034".into()));
        assert_eq!(check(vec![1,3,4,999999999999]).1, "0002, 0005-999999999998");
    }

    #[test]
    fn sequence_rows_keep_the_files_in_frame_order_and_skip_directories() {
        use rf_core::entry::EntryKind;
        let mut entries = ["file0002.png", "file0001.png", "file001.png", "file0001.EXR", "file0002.exr", "file0003.png"]
            .map(|n| Entry::new(n, EntryKind::File, 0, 0, 0, 0)).to_vec();
        entries.push(Entry::new("file0004.png", EntryKind::Dir, 0, 0, 0, 0));
        let mut visible = vec![6, 4, 3, 2, 0, 1];
        let groups = collapse(&entries, &mut visible);
        assert_eq!(visible, [6, 3, 2, 1]);
        let pair = &groups["file0001.png"];
        assert_eq!(pair.label, "file[0001-0002].png");
        assert_eq!(pair.xstudio_name, "file{:04d}.png");
        assert_eq!(groups["file0001.EXR"].label, "file[0001-0002].EXR");
        let first = Path::new("shots/file0001.EXR");
        assert_eq!(groups["file0001.EXR"].paths(first).collect::<Vec<_>>(), [first.to_owned(), first.with_file_name("file0002.exr")]);
    }

    #[test]
    fn sequence_steps_and_unpadded_frames_reach_xstudio() {
        let entries = ["a.1001.exr", "a.1003.exr", "a.1007.exr", "a.1009.exr", "frame9.png", "frame10.png", "b.1.dpx", "b.2.dpx"]
            .map(|n| Entry::new(n, rf_core::entry::EntryKind::File, 0, 0, 0, 0));
        let rows = collapse(&entries, &mut (0..8).collect());
        let stepped = &rows["a.1001.exr"];
        assert_eq!(stepped.label, "a.[1001-1003x2, 1007-1009x2].exr");
        assert_eq!(stepped.gaps, "1005");
        assert_eq!(stepped.xstudio_name, "a.1001-1003x2,1007-1009x2####.exr");
        assert_eq!(rows["frame9.png"].xstudio_name, "frame{:01d}.png");
        assert_eq!(rows["b.1.dpx"].xstudio_name, "b.1-2@.dpx");
    }

    #[test]
    fn sequence_keeps_real_first_frame_and_separates_padding() {
        let entries: Vec<_> = ["雪.0003.exr","雪.0001.exr","雪.01.exr","雪.0001.jpg","雪.0002.txt"]
            .map(|n| Entry::new(n, rf_core::entry::EntryKind::File, 0, 0, 0, 0)).into();
        let mut visible = vec![0,1,2,3,4];
        let labels = collapse(&entries, &mut visible);
        assert_eq!(visible, [1,2,3,4]);
        assert_eq!(labels["雪.0001.exr"].label, "雪.[0001, 0003].exr");
        assert_eq!(labels["雪.0001.exr"].gaps, "0002");
    }

    #[test]
    fn sequence_paths_keep_padding_brackets_and_gaps_without_the_warning() {
        let entries = ["⚠ 雪[eye].0004.exr", "⚠ 雪[eye].0001.exr", "⚠ 雪[eye].0002.exr", "c.11.png", "c.10.png"]
            .map(|n| Entry::new(n, rf_core::entry::EntryKind::File, 0, 0, 0, 0));
        let dir = Path::new("my folder");
        let groups = collapse(&entries, &mut vec![0, 1, 2, 3, 4]);
        let reversed = collapse(&entries, &mut vec![4, 3, 2, 1, 0]);
        let path = dir.join("⚠ 雪[eye].0001.exr");
        let row = Group::at(&groups, &path).unwrap();
        assert_eq!(row.label, "⚠ 雪[eye].[0001-0002, 0004].exr");
        assert_eq!(row.gaps, "0003");
        assert!(groups["c.10.png"].gaps.is_empty());
        assert_eq!(row.copy_path(&path), dir.join("⚠ 雪[eye].[0001-0002, 0004].exr"));
        assert_eq!(groups["c.10.png"].copy_path(&dir.join("c.10.png")), dir.join("c.[10-11].png"));
        assert_eq!(row.copy_path(&path), Group::at(&reversed, &path).unwrap().copy_path(&path));
    }

    #[test]
    fn xstudio_can_find_frames_after_an_underscore() {
        let entries = ["render_0001.png", "render_0002.png"]
            .map(|n| Entry::new(n, rf_core::entry::EntryKind::File, 0, 0, 0, 0));
        let groups = collapse(&entries, &mut vec![0, 1]);
        assert_eq!(groups["render_0001.png"].xstudio_name, "render_{:04d}.png");
    }

    #[test]
    fn sequence_label_ends_at_the_extension() {
        let entries: Vec<_> = (1001..=1351).map(|n| {
            Entry::new(&format!("shot.{n}.exr"), rf_core::entry::EntryKind::File, 0, 0, 0, 0)
        }).collect();
        let mut visible = (0..351).collect();
        let labels = collapse(&entries, &mut visible);
        assert_eq!(visible, [0]);
        assert_eq!(labels["shot.1001.exr"].label, "shot.[1001-1351].exr");
        assert_eq!(labels["shot.1001.exr"].xstudio_name, "shot.1001-1351####.exr");
    }
}
