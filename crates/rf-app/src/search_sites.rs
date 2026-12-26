//! Search shortcuts: the first word names a site and the rest is looked up there (`yt lo-fi`, `gh rust`, `wiki ada lovelace`). Pure:
//! nothing is sent anywhere until the row is opened, in the default browser, like the web search's own row.

/// A site that a short word stands for.
struct Site {
    words: &'static [&'static str],
    name: &'static str,
    /// The address up to the search words.
    address: &'static str,
}

const SITES: &[Site] = &[
    Site { words: &["yt", "youtube"], name: "YouTube", address: "https://www.youtube.com/results?search_query=" },
    Site { words: &["gh", "github"], name: "GitHub", address: "https://github.com/search?q=" },
    Site { words: &["wiki", "wikipedia"], name: "Wikipedia", address: "https://www.wikipedia.org/w/index.php?search=" },
    Site { words: &["maps"], name: "Google Maps", address: "https://www.google.com/maps/search/?api=1&query=" },
    Site { words: &["so", "stackoverflow"], name: "Stack Overflow", address: "https://stackoverflow.com/search?q=" },
    Site { words: &["reddit"], name: "Reddit", address: "https://www.reddit.com/search/?q=" },
];

/// What a typed shortcut opens.
#[derive(Debug, PartialEq, Eq)]
pub struct Found<'a> {
    pub site: &'static str,
    pub words: &'a str,
    pub url: String,
}

/// The shortcut `query` begins with. `None` without one, and for the word alone: "maps" is then an app or a file like any other.
pub fn find(query: &str) -> Option<Found<'_>> {
    let (word, rest) = query.trim().split_once(char::is_whitespace)?;
    let words = rest.trim();
    let site = SITES.iter().find(|s| s.words.iter().any(|w| w.eq_ignore_ascii_case(word)))?;
    Some(Found { site: site.name, words, url: format!("{}{}", site.address, crate::quick_search::encode_query(words)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_word_names_the_site_and_the_rest_is_looked_up() {
        let f = find("yt lo-fi beats").unwrap();
        assert_eq!((f.site, f.words, f.url.as_str()), ("YouTube", "lo-fi beats", "https://www.youtube.com/results?search_query=lo-fi+beats"));
        assert_eq!(find("  GH   rust & c++ ").unwrap().url, "https://github.com/search?q=rust+%26+c%2B%2B");
        assert_eq!(find("wiki İstanbul").unwrap().url, "https://www.wikipedia.org/w/index.php?search=%C4%B0stanbul");
    }

    #[test]
    fn a_word_alone_or_inside_another_is_no_shortcut() {
        for q in ["", "yt", "maps ", "ytmusic lo-fi", "my gh rust", "github-desktop setup"] {
            assert_eq!(find(q), None, "{q}");
        }
    }

    #[test]
    fn no_word_stands_for_two_sites() {
        let mut all: Vec<_> = SITES.iter().flat_map(|s| s.words).collect();
        let count = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), count);
    }
}
