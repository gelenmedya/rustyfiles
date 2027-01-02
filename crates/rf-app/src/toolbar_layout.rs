//! The order of the command bar's buttons, the lines between them, and how each one is shown (issues 373, 374, 248, 258, 295).
//!
//! WHAT CAN BE ARRANGED: every button of the bar and lines ("sep") anywhere among them, in one order with a gap ("gap") between its
//! left and its right side. By default the right side is the button that folds the groups, filter, sort, view and the preview pane
//! (Sort and View stand at the left in the Windows File Explorer look). The user's own commands follow the left side.
//!
//! HOW IT IS KEPT (`Settings::toolbar_order`, `toolbar_look`): a list of names in order, with "sep" for a line; an empty list is the
//! default order. Until issue 7657 the buttons at the right had a list of their own (`toolbar_right_order`) and always stood after
//! this one: `order` still reads both, so a bar arranged before that looks the same, and the first change writes the one list.
//! A name the list does not have stands in its default place at the end; a name the look does not use is skipped.
//! A button's look is "name=icon", "name=text" or "name=both"; a button not named there is drawn as it always was.
//!
//! Everything here is pure.

/// A line between two buttons, in the saved order.
pub const SEP: &str = "sep";

/// Where the bar's right side begins: the buttons after it in the order stand at the right (issue 405, discussion 676: "allow users to
/// move items from the left side to the right side"). Every order has it once.
pub const GAP: &str = "gap";

/// The left side in the ordinary look, as it always stood.
/// (the three selection commands, issue 406, and the View menu's switches, issue 405, are off unless asked for, as Undo and Redo; so
/// is a button for each layout, issue 3562, and the folder organizer, issue 1887)
pub const DEFAULT: [&str; 37] = [
    "new", "newfolder", SEP, "cut", "copy", "paste", "rename", "share", "ferry", "rotateleft", "rotateright", "delete", "props", "edit", "terminal", "terminaladmin", "hidden", "extensions", "dual", "shelf", "refresh",
    "undo", "redo", "selectall", "selectnone", "invertsel", "selectsame", "compress", "extract", "organize",
    "viewdetails", "viewlist", "viewcards", "viewgrid", "viewphotos", "viewcolumns", "more",
];

/// The left side in the Windows File Explorer look (Sort and View stand in it there, Properties at its end).
pub const DEFAULT_EXPLORER: [&str; 40] = [
    "new", "newfolder", SEP, "cut", "copy", "paste", "rename", "share", "ferry", "rotateleft", "rotateright", "delete", "edit", "terminal", "terminaladmin", "hidden", "extensions", "dual", "shelf", "refresh", "undo",
    "redo", "selectall", "selectnone", "invertsel", "selectsame", "compress", "extract", "organize",
    "viewdetails", "viewlist", "viewcards", "viewgrid", "viewphotos", "viewcolumns", SEP, "sort", "view", "more", "props",
];

fn default_of(explorer: bool) -> &'static [&'static str] {
    if explorer { &DEFAULT_EXPLORER } else { &DEFAULT }
}

/// The right side's buttons in the ordinary look and in the Windows File Explorer look (there Sort and View stand at the left), without
/// the line before the preview pane's.
const RIGHT: [&str; 5] = ["groups", "filter", "sort", "view", "preview"];
const RIGHT_EXPLORER: [&str; 3] = ["groups", "filter", "preview"];

fn right_of(explorer: bool) -> &'static [&'static str] {
    if explorer { &RIGHT_EXPLORER } else { &RIGHT }
}

/// The buttons that are on the bar unless the user hides them (`toolbar_hidden`); the others are off unless asked for (`toolbar_extra`).
const ON: [&str; 14] = ["new", "cut", "copy", "paste", "rename", "share", "delete", "props", "more", "groups", "filter", "sort", "view", "preview"];

/// The whole bar's order, as the settings have it.
pub fn bar_order(s: &crate::settings::Settings) -> Vec<String> {
    let shown = |name: &str| {
        let listed = |list: &[String]| list.iter().any(|k| k == name);
        if ON.contains(&name) { !listed(&s.toolbar_hidden) } else { listed(&s.toolbar_extra) }
    };
    order(&s.toolbar_order, &s.toolbar_right_order, shown, s.windows_file_explorer_theme)
}

/// The bar's order for this look: the saved names that the look has (each button once, lines as saved), then the buttons the saved list
/// does not name, in their default order on their default side. An empty list is the default order with its lines. `saved_right` is the
/// old list of the buttons at the right, read while `saved` has none of them; `shown` says which buttons are on the bar.
fn order(saved: &[String], saved_right: &[String], shown: impl Fn(&str) -> bool, explorer: bool) -> Vec<String> {
    let (default, right) = (default_of(explorer), right_of(explorer));
    if saved.is_empty() {
        return default.iter().map(|s| s.to_string()).chain(Some(GAP.to_string())).chain(old_right_group(saved_right, shown, explorer)).collect();
    }
    // (Filter and the preview pane's button are in both looks' right side, so the one list always has them and the old left one never.
    // Sort and View alone say nothing: an old list arranged in the Explorer look has them too, and the ordinary look left them out)
    let one_list = saved.iter().any(|n| n == "filter" || n == "preview");
    let mut out: Vec<String> = Vec::new();
    for name in saved {
        let known = name == SEP || name == GAP || default.contains(&name.as_str()) || one_list && right.contains(&name.as_str());
        if known && (name == SEP || !out.contains(name)) {
            out.push(name.clone());
        }
    }
    // (a button the saved list does not name goes to the left side, before the gap)
    let gap_at = out.iter().position(|o| o == GAP).unwrap_or(out.len());
    let missing: Vec<String> = default.iter().filter(|n| **n != SEP && !out.iter().any(|o| o == *n)).map(|n| n.to_string()).collect();
    out.splice(gap_at..gap_at, missing);
    if !out.iter().any(|o| o == GAP) {
        out.push(GAP.to_string());
    }
    if one_list {
        let missing: Vec<String> = right.iter().filter(|n| !out.iter().any(|o| o == *n)).map(|n| n.to_string()).collect();
        out.extend(missing);
    } else {
        // (a line at either end of the buttons moved to the right was not drawn. Now that other buttons follow in the same order it
        // would be, and a bar nobody touched would look different)
        let gap_at = out.iter().position(|o| o == GAP).unwrap_or(out.len());
        let moved = out.split_off((gap_at + 1).min(out.len()));
        let first = moved.iter().position(|n| n != SEP && shown(n));
        let last = moved.iter().rposition(|n| n != SEP && shown(n));
        let drawn = |i: usize| first.is_some_and(|f| f < i) && last.is_some_and(|l| i < l);
        out.extend(moved.into_iter().enumerate().filter(|(i, n)| n != SEP || drawn(*i)).map(|(_, n)| n));
        out.extend(old_right_group(saved_right, shown, explorer));
    }
    out
}

/// The buttons at the right as they stood while they had a list of their own (issue 405): the one that folds the groups, the saved names
/// this look has, each once, then the ones that list does not name. The preview pane's button had its line before it wherever it stood.
fn old_right_group(saved: &[String], shown: impl Fn(&str) -> bool, explorer: bool) -> Vec<String> {
    let all = right_of(explorer);
    let mut out: Vec<String> = vec!["groups".to_string()];
    for n in saved.iter().map(String::as_str).filter(|n| all.contains(n)).chain(all.iter().copied()) {
        if out.iter().any(|o| o == n) {
            continue;
        }
        if n == "preview" && shown(n) {
            out.push(SEP.to_string());
        }
        out.push(n.to_string());
    }
    out
}

/// Whether the button stands at the right by default and stays on the bar however narrow it is: it has no row in the "…" menu.
pub fn stays_on_bar(name: &str, explorer: bool) -> bool {
    name != "groups" && right_of(explorer).contains(&name)
}

/// The order after the entry at `ix` moved one place up (towards the start) or down. Out of range: unchanged.
pub fn moved(order: &[String], ix: usize, up: bool) -> Vec<String> {
    let mut v = order.to_vec();
    let other = if up { ix.checked_sub(1) } else { Some(ix + 1) };
    if let Some(j) = other.filter(|&j| j < v.len() && ix < v.len()) {
        v.swap(ix, j);
    }
    v
}

/// The order with a line added at the end (the user moves it where they want it).
pub fn with_line(order: &[String]) -> Vec<String> {
    let mut v = order.to_vec();
    v.push(SEP.to_string());
    v
}

/// The order without the entry at `ix` (a line the user takes away).
pub fn without(order: &[String], ix: usize) -> Vec<String> {
    let mut v = order.to_vec();
    if ix < v.len() {
        v.remove(ix);
    }
    v
}

/// What is drawn, in order, from what each entry gives (`None` for a line): no line at either end and never two together, so a
/// line next to a hidden button does not stand alone. The right side may begin with one (`right`): the preview pane's button has its
/// line there when nothing else stands at the right.
pub fn tidy<T>(items: Vec<Option<T>>, right: bool) -> Vec<Option<T>> {
    let mut out: Vec<Option<T>> = Vec::with_capacity(items.len());
    for it in items {
        if it.is_none() && out.last().map_or(!right, |l: &Option<T>| l.is_none()) {
            continue;
        }
        out.push(it);
    }
    while out.last().is_some_and(|l| l.is_none()) {
        out.pop();
    }
    out
}

/// One place of the bar, as wide as it was drawn, px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// A line between two buttons.
    Line,
    /// A button with a menu of its own (New, Sort, "…"), or with no row in the "…" menu (Filter): it always stays.
    Menu(f32),
    /// A plain command: with no room for it, it is a row of the "…" menu.
    Command(f32),
}

/// How wide the places of one side are, with the gap after each, when the last commands (`left_out`) are not drawn; the lines are
/// tidied as on the bar (`right`: its right side).
pub fn places_width(places: &[Place], right: bool, left_out: usize, line: f32, gap: f32) -> f32 {
    let commands = places.iter().filter(|p| matches!(p, Place::Command(_))).count();
    let mut keep = commands.saturating_sub(left_out);
    let mut shown = Vec::with_capacity(places.len());
    for p in places {
        match *p {
            Place::Line => shown.push(None),
            Place::Menu(w) => shown.push(Some(w)),
            Place::Command(w) if keep > 0 => {
                keep -= 1;
                shown.push(Some(w));
            }
            Place::Command(_) => {}
        }
    }
    tidy(shown, right).into_iter().map(|w| w.unwrap_or(line) + gap).sum()
}

/// How many commands, from the end of the order, the bar has no room for: they go into the "…" menu, as in Explorer. `left` and
/// `right` are the two sides of the gap, `room` the width there is for both, `now` how many are left out at present. A command comes
/// back only with a few pixels to spare: a width rounded differently must not take it in and out on every frame.
pub fn commands_left_out(left: &[Place], right: &[Place], room: f32, now: usize, line: f32, gap: f32) -> usize {
    let commands = |side: &[Place]| side.iter().filter(|p| matches!(p, Place::Command(_))).count();
    let (on_left, on_right) = (commands(left), commands(right));
    let least = |room: f32| {
        (0..on_left + on_right)
            .find(|&out| places_width(left, false, out.saturating_sub(on_right), line, gap) + places_width(right, true, out.min(on_right), line, gap) <= room)
            .unwrap_or(on_left + on_right)
    };
    let needed = least(room + 0.5);
    if needed >= now { needed } else { least(room - 4.).min(now) }
}

/// How many of the buttons that stay (`stays_on_bar`) a pane's own bar has room for (Settings → `dual_pane_own_toolbar`), `width` px
/// wide: the last ones are left out. WHY: they have no row in the "…" menu, and a pane can be dragged to a small part of the window,
/// where the last one stood cut in half at the edge. New and "…" always stay (in the Explorer look Sort and View too).
pub fn right_buttons_that_fit(width: f32, explorer: bool) -> usize {
    // (as wide as they are drawn with their usual pictures, a few pixels to spare)
    let (always, each) = (if explorer { 250. } else { 150. }, 50.);
    ((width - always) / each).max(0.) as usize
}

/// Whether the View button menu leaves out the switch `key` because that item is already pinned as a button of the command bar
/// (discussion 2971): "hidden", "extensions", "dual" and "shelf" stand on the bar through `toolbar_extra`, and offering them in the
/// menu too shows the same option twice. With the bar hidden nothing is pinned on it, so the menu keeps every switch (as the More
/// menu does, issue 402).
pub fn view_item_pinned(show_toolbar: bool, toolbar_extra: &[String], key: &str) -> bool {
    show_toolbar && toolbar_extra.iter().any(|k| k == key)
}

/// How a button is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// As it always was (most are a picture; New and, in a wide window of the Explorer look, Sort and View have their word too).
    Auto,
    Icon,
    Text,
    Both,
}

impl Look {
    fn word(self) -> Option<&'static str> {
        match self {
            Look::Auto => None,
            Look::Icon => Some("icon"),
            Look::Text => Some("text"),
            Look::Both => Some("both"),
        }
    }

    /// Whether the picture is drawn, given what the button did before (`auto_icon`).
    pub fn icon(self) -> bool {
        self != Look::Text
    }

    /// Whether the word is drawn, given whether the button had it before (`auto_word`).
    pub fn word_shown(self, auto_word: bool) -> bool {
        match self {
            Look::Auto => auto_word,
            Look::Icon => false,
            Look::Text | Look::Both => true,
        }
    }
}

/// The look saved for button `name`.
pub fn look_of(saved: &[String], name: &str) -> Look {
    saved
        .iter()
        .filter_map(|e| e.split_once('='))
        .find(|(n, _)| *n == name)
        .map(|(_, l)| match l {
            "icon" => Look::Icon,
            "text" => Look::Text,
            "both" => Look::Both,
            _ => Look::Auto,
        })
        .unwrap_or(Look::Auto)
}

/// The saved looks with button `name` set to `look` (Auto takes it out).
pub fn with_look(saved: &[String], name: &str, look: Look) -> Vec<String> {
    let mut v: Vec<String> = saved.iter().filter(|e| e.split_once('=').is_none_or(|(n, _)| n != name)).cloned().collect();
    if let Some(w) = look.word() {
        v.push(format!("{name}={w}"));
    }
    v
}

/// The bar's pictures, px: small, medium (as they always were) and large.
pub fn icon_px(size: crate::settings::ToolbarIconSize) -> f32 {
    match size {
        crate::settings::ToolbarIconSize::Small => 14.0,
        crate::settings::ToolbarIconSize::Medium => 16.0,
        crate::settings::ToolbarIconSize::Large => 20.0,
    }
}

#[cfg(test)]
mod view_item_pinned_tests {
    use super::view_item_pinned;

    /// Discussion 2971: a View menu switch whose item is pinned to the toolbar is left out; unpinned, it is in the menu again.
    #[test]
    fn pinned_view_items_are_left_out_and_unpinned_ones_stay() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let all = ["hidden", "extensions", "dual", "shelf"];
        for key in all {
            assert!(!view_item_pinned(true, &s(&[]), key), "{key} unpinned: in the menu");
            assert!(view_item_pinned(true, &s(&[key]), key), "{key} pinned: left out of the menu");
        }
        let pinned = s(&["hidden", "extensions", "dual", "shelf"]);
        assert!(all.iter().all(|k| view_item_pinned(true, &pinned, k)), "all four pinned: all four left out");
        assert!(!view_item_pinned(true, &pinned, "preview"), "a key that is not one of the four is not affected");
        assert!(!view_item_pinned(false, &pinned, "hidden"), "the bar hidden: nothing is pinned on it, the menu keeps the switch");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// The order with every button on the bar and nothing in the old list of the right side.
    fn order(saved: &[String], explorer: bool) -> Vec<String> {
        super::order(saved, &[], |_| true, explorer)
    }

    /// What stands right of the gap.
    fn right_side(order: &[String]) -> &[String] {
        &order[order.iter().position(|x| x == GAP).unwrap() + 1..]
    }

    #[test]
    fn an_empty_list_is_the_default_order_and_a_saved_one_keeps_every_button_once() {
        let whole = |l: &[&str], r: &[&str]| l.iter().chain(Some(&GAP)).chain(r).map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(order(&[], false), whole(&DEFAULT, &["groups", "filter", "sort", "view", SEP, "preview"]));
        assert_eq!(order(&[], true), whole(&DEFAULT_EXPLORER, &["groups", "filter", SEP, "preview"]));
        let o = order(&s(&["delete", "sep", "cut", "cut", "nonsense", "sort"]), false);
        assert_eq!(&o[..3], &s(&["delete", "sep", "cut"])[..], "the saved part, each button once, unknown names and Sort (not in this look) out");
        for name in DEFAULT.iter().filter(|n| **n != SEP) {
            assert_eq!(o.iter().filter(|x| x == name).count(), 1, "{name} once");
        }
        assert!(order(&s(&["sort"]), true).starts_with(&s(&["sort"])), "Sort is the Explorer look's");
    }

    /// Issue 405: buttons moved past the gap stand at the right; a button the saved list misses goes to the left side.
    #[test]
    fn the_gap_is_there_once_and_new_buttons_stay_left_of_it() {
        let o = order(&s(&["cut", "gap", "dual", "shelf", "gap"]), false);
        assert_eq!(o.iter().filter(|x| *x == GAP).count(), 1);
        let gap = o.iter().position(|x| x == GAP).unwrap();
        assert!(o[gap + 1..].starts_with(&s(&["dual", "shelf"])), "what was after it stays after it");
        assert!(o[..gap].iter().any(|x| x == "copy"), "a button not named goes to the left");
    }

    /// Issue 7657: a bar arranged while the buttons at the right had their own list keeps its look, its lines included.
    #[test]
    fn a_bar_arranged_before_there_was_one_order_stays_as_it_was() {
        let old = |saved: &[&str], right: &[&str], hidden: &[&str], explorer: bool| super::order(&s(saved), &s(right), |n| !hidden.contains(&n), explorer);
        // the old right list, without anything arranged at the left
        assert_eq!(right_side(&old(&[], &["preview", "filter"], &[], false)), &s(&["groups", SEP, "preview", "filter", "sort", "view"])[..]);
        assert_eq!(right_side(&old(&[], &["sort", "preview"], &[], true)), &s(&["groups", SEP, "preview", "filter"])[..], "Sort stands at the left there");
        // buttons moved to the right stood before those
        let o = old(&["cut", "gap", "dual", "sep", "shelf"], &["view", "filter", "sort", "preview"], &[], false);
        assert_eq!(right_side(&o), &s(&["dual", SEP, "shelf", "groups", "view", "filter", "sort", SEP, "preview"])[..]);
        // a line at either end of them was not drawn, nor one beside a hidden button there, nor the preview's without its button
        let o = old(&["cut", "gap", "sep", "dual", "sep", "shelf", "sep"], &[], &["shelf", "preview"], false);
        assert_eq!(right_side(&o), &s(&["dual", "shelf", "groups", "filter", "sort", "view", "preview"])[..]);
        // Sort and View of a list arranged in the Explorer look: at the right in the ordinary one, as before
        let o = old(&["sort", "view", "cut"], &[], &[], false);
        assert_eq!(right_side(&o), &s(&["groups", "filter", "sort", "view", SEP, "preview"])[..]);
        assert!(old(&["sort", "view", "cut"], &[], &[], true).starts_with(&s(&["sort", "view", "cut"])));
    }

    /// Issue 7657: any button stands on either side, among the others, and a line before Filter is kept.
    #[test]
    fn the_buttons_at_the_right_move_among_the_others() {
        for explorer in [false, true] {
            let start = order(&[], explorer);
            let first = |o: &[String], name: &str| o.iter().position(|x| x == name).unwrap();
            // View up to the first place, one step at a time, each step saved and read again
            let mut o = start.clone();
            while first(&o, "view") > 0 {
                o = order(&moved(&o, first(&o, "view"), true), explorer);
            }
            assert_eq!(o[0], "view");
            assert_eq!(o.len(), start.len(), "nothing is lost or doubled on the way");
            // the old list of the right side says nothing once there is one order
            assert_eq!(super::order(&o, &s(&["preview", "view"]), |_| true, explorer), o);
            let mut o = start;
            let at = first(&o, "filter");
            o.insert(at, SEP.to_string());
            assert_eq!(order(&o, explorer), o, "a line before Filter stays");
        }
        // arranged in the ordinary look, then the Explorer look: each button where it was put
        let o = order(&s(&["view", "cut", "gap", "filter", "sort", "preview"]), true);
        assert_eq!(o[0], "view");
        assert!(right_side(&o).starts_with(&s(&["filter", "sort", "preview"])));
    }

    /// Issue 1887: an order saved before the organizer's button was there stays as it was; the button joins it at the end of the left side.
    #[test]
    fn the_organize_button_does_not_move_a_saved_order() {
        for explorer in [false, true] {
            let saved: Vec<String> = order(&[], explorer).into_iter().filter(|n| n != "organize").rev().collect();
            let now = order(&saved, explorer);
            assert_eq!(now.iter().filter(|n| *n != "organize").cloned().collect::<Vec<_>>(), saved);
            let at = now.iter().position(|n| n == "organize").unwrap();
            assert_eq!(now[at + 1], GAP);
        }
    }

    #[test]
    fn entries_move_one_place_and_lines_come_and_go() {
        let o = s(&["a", "b", "c"]);
        assert_eq!(moved(&o, 1, true), s(&["b", "a", "c"]));
        assert_eq!(moved(&o, 1, false), s(&["a", "c", "b"]));
        assert_eq!(moved(&o, 0, true), o, "the first one cannot go up");
        assert_eq!(moved(&o, 2, false), o, "the last one cannot go down");
        assert_eq!(with_line(&o), s(&["a", "b", "c", "sep"]));
        assert_eq!(without(&s(&["a", "sep", "b"]), 1), s(&["a", "b"]));
    }

    #[test]
    fn lines_never_stand_at_the_ends_or_together() {
        let got = tidy(vec![None, Some(1), None, None, Some(2), None], false);
        assert_eq!(got, vec![Some(1), None, Some(2)]);
        assert_eq!(tidy::<u8>(vec![None, None], false), vec![]);
        // the right side may begin with one, for the preview pane's button alone
        assert_eq!(tidy(vec![None, None, Some(1), None], true), vec![None, Some(1)]);
        assert_eq!(tidy::<u8>(vec![None, None], true), vec![]);
    }

    #[test]
    fn commands_with_no_room_leave_the_bar_from_the_end() {
        // New | Cut Copy Paste …, and on the right side one command: 50 + 9 + 3 * 36 + 40 + 36, a gap of 2 after each
        let left = [Place::Menu(50.), Place::Line, Place::Command(36.), Place::Command(36.), Place::Command(36.), Place::Menu(40.)];
        let right = [Place::Command(36.)];
        let out = |room: f32, now: usize| commands_left_out(&left, &right, room, now, 9., 2.);
        assert_eq!(places_width(&left, false, 0, 9., 2.) + places_width(&right, true, 0, 9., 2.), 257.);
        assert_eq!(out(257., 0), 0, "just enough: all stay");
        assert_eq!(out(256., 0), 1, "the last one of the order, the right side's, goes first");
        assert_eq!(out(218., 0), 2);
        assert_eq!(out(181., 0), 2);
        assert_eq!(out(180., 0), 3);
        assert_eq!(out(10., 0), 4, "the buttons with a menu stay whatever the width");
        // with no command left the line beside them goes too
        assert_eq!(places_width(&left, false, 3, 9., 2.), 50. + 9. + 40. + 6.);
        assert_eq!(places_width(&[Place::Command(36.), Place::Line, Place::Menu(40.)], false, 1, 9., 2.), 42.);
        assert_eq!(commands_left_out(&[], &[], 0., 0, 9., 2.), 0);
    }

    #[test]
    fn a_command_comes_back_only_with_room_to_spare() {
        let places = [Place::Command(36.), Place::Command(36.)];
        let out = |room: f32, now: usize| commands_left_out(&places, &[], room, now, 9., 2.);
        assert_eq!(out(76., 0), 0);
        assert_eq!(out(76., 1), 1, "it fits to the pixel, but it was out");
        assert_eq!(out(80., 1), 0);
        // the same width, whatever the count was before: it settles and stays
        for room in 0..90 {
            for now in 0..=2 {
                let settled = out(room as f32, now);
                assert_eq!(out(room as f32, settled), settled, "room {room}, now {now}");
            }
        }
    }

    #[test]
    fn a_narrow_panes_own_bar_leaves_out_its_last_right_hand_buttons() {
        let shown = |width: f32, explorer: bool| {
            let mut order = order(&[], explorer);
            order.retain(|n| stays_on_bar(n, explorer));
            order.truncate(right_buttons_that_fit(width, explorer));
            order
        };
        assert_eq!(shown(640., false), s(&["filter", "sort", "view", "preview"]), "an ordinary pane has them all");
        assert_eq!(shown(322., false), s(&["filter", "sort", "view"]), "the preview's was cut in half here");
        assert_eq!(shown(322., true), s(&["filter"]));
        assert_eq!(shown(90., false), Vec::<String>::new());
        assert_eq!(shown(0., true), Vec::<String>::new());
    }

    #[test]
    fn a_buttons_look_is_saved_by_its_name() {
        let saved = with_look(&[], "cut", Look::Both);
        assert_eq!(look_of(&saved, "cut"), Look::Both);
        assert_eq!(look_of(&saved, "copy"), Look::Auto);
        let saved = with_look(&saved, "cut", Look::Text);
        assert_eq!(saved, s(&["cut=text"]), "one entry per button");
        assert_eq!(with_look(&saved, "cut", Look::Auto), Vec::<String>::new());
        assert!(!Look::Text.icon() && Look::Text.word_shown(false));
        assert!(Look::Auto.word_shown(true) && !Look::Icon.word_shown(true));
    }
}
