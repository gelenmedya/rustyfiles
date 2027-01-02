//! A word of the user's own in HyperSearch (Settings → Search → "Words and commands"): the value in the settings file. What it
//! does when it is typed is rf-app's `quick_search/words.rs`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchWord {
    pub word: String,
    /// A folder, a file, a program (its path or its name on PATH), a script or a web address.
    pub opens: String,
    /// What the program or script gets. `{text}` is what was typed after the word (in a web address too), `{folder}` the open folder,
    /// `{selection}` the items selected in it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
    #[serde(default)]
    pub admin: bool,
}

impl SearchWord {
    /// Whether it waits for a text after the word.
    pub fn takes_text(&self) -> bool {
        self.opens.contains("{text}") || self.arguments.contains("{text}")
    }
}
