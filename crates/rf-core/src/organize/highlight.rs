//! The rules that only colour: which colour a file of a folder gets behind it in the file list (issue 4238). They never become a
//! step of a [`super::plan`], so nothing here moves, renames or changes a file.

use std::path::Path;

use super::rule::{Action, FileFact, Rule};
use super::safety::{is_inside, norm};

/// The highlight rules that are switched on, in the order of the list.
pub struct Highlighter {
    /// The rule's folder (see [`norm`]), the rule, its colour as 0xRRGGBB.
    rules: Vec<(String, Rule, u32)>,
}

impl Highlighter {
    pub fn new(rules: &[Rule]) -> Self {
        let one = |r: &Rule| match r.action {
            Action::Highlight { color } if r.enabled && r.validate().is_ok() => Some((norm(&r.folder), r.clone(), color & 0xFF_FFFF)),
            _ => None,
        };
        Self { rules: rules.iter().filter_map(one).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// The rules that look at the files of `dir`, with their colours; the first one that matches a file wins.
    pub fn for_dir(&self, dir: &Path) -> Vec<(&Rule, u32)> {
        let dir = norm(dir);
        self.rules.iter().filter(|(root, r, _)| dir == *root || (r.subfolders && is_inside(&dir, root))).map(|(_, r, c)| (r, *c)).collect()
    }
}

/// The colour of a file among the rules of its folder ([`Highlighter::for_dir`]).
pub fn color_of(rules: &[(&Rule, u32)], file: &FileFact, now_ms: i64) -> Option<u32> {
    rules.iter().find(|(r, _)| r.matches(file, now_ms)).map(|(_, c)| *c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::organize::rule::{Cmp, Condition, FileKind};
    use std::path::PathBuf;

    fn rule(folder: &str, ext: &str, color: u32) -> Rule {
        let conditions = vec![Condition::Extension { list: vec![ext.into()] }];
        Rule { name: "r".into(), folder: PathBuf::from(folder), conditions, action: Action::Highlight { color }, ..Rule::default() }
    }

    fn color(rules: &[Rule], dir: &str, name: &str, size: u64) -> Option<u32> {
        let h = Highlighter::new(rules);
        color_of(&h.for_dir(Path::new(dir)), &FileFact::new(Path::new(dir).join(name), size, 0, 0, FileKind::Other), 0)
    }

    /// The example of issue 4238: the PDF files of a folder between two sizes.
    #[test]
    fn files_that_match_get_the_rules_colour() {
        let mut r = rule(r"D:\In", "pdf", 0xFF9F0A);
        r.conditions.push(Condition::Size { cmp: Cmp::Greater, bytes: 20 });
        r.conditions.push(Condition::Size { cmp: Cmp::Less, bytes: 40 });
        let rules = [r];
        assert_eq!(color(&rules, r"D:\In", "a.PDF", 30), Some(0xFF9F0A));
        assert_eq!(color(&rules, r"d:\in\", "a.pdf", 30), Some(0xFF9F0A));
        assert_eq!(color(&rules, r"D:\In", "a.pdf", 50), None);
        assert_eq!(color(&rules, r"D:\In", "a.txt", 30), None);
        assert_eq!(color(&rules, r"D:\In\Sub", "a.pdf", 30), None, "subfolders only when the rule says so");
        assert_eq!(color(&rules, r"D:\Inbox", "a.pdf", 30), None);
    }

    #[test]
    fn the_first_matching_rule_that_is_on_wins() {
        let mut rules = [rule(r"D:\In", "pdf", 1), rule(r"D:\", "pdf", 2), rule(r"D:\In", "txt", 3)];
        rules[1].subfolders = true;
        assert_eq!(color(&rules, r"D:\In", "a.pdf", 1), Some(1));
        assert_eq!(color(&rules, r"D:\In\Sub", "a.pdf", 1), Some(2));
        assert_eq!(color(&rules, r"D:\In", "a.txt", 1), Some(3));
        rules[0].enabled = false;
        assert_eq!(color(&rules, r"D:\In", "a.pdf", 1), Some(2));
        rules[1].action = Action::Recycle;
        assert_eq!(color(&rules, r"D:\In", "a.pdf", 1), None, "other rules give no colour");
    }
}
