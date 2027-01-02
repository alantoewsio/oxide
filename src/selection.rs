//! Which items of a file list are selected, and what their check boxes show.
//! Nothing here draws, reads input or calls Windows, so that any file list, on
//! any platform, can go by the same rules.
use std::collections::HashSet;
use std::hash::Hash;

/// Where an item was clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    /// Its check box. Ctrl and Shift make no difference there.
    CheckBox,
    /// Anywhere else on it.
    /// Windows' view sees to these itself; a file list of Oxide's own would not.
    #[cfg_attr(not(test), expect(dead_code))]
    Item { ctrl: bool, shift: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckBox {
    Hidden,
    Empty,
    Checked,
}

/// The selected items. `K` names an item and must stay the same when the list
/// is sorted or changes, so a position in the list won't do; unless the selection is
/// made anew for each paint and click, as in boxes, and no item moves during one.
pub struct Selection<K> {
    items: HashSet<K>,
    /// Where a range selected with Shift starts.
    anchor: Option<K>,
}
impl<K> Default for Selection<K> {
    fn default() -> Self {
        Selection { items: HashSet::new(), anchor: None }
    }
}

impl<K: Clone + Eq + Hash> Selection<K> {
    pub fn items(&self) -> &HashSet<K> {
        &self.items
    }
    /// Takes over a selection made by other means: Select all, dragging, the
    /// keyboard, or items that are gone. Ranges still start where they did.
    pub fn replace(&mut self, items: impl IntoIterator<Item = K>) {
        self.items.clear();
        self.items.extend(items);
    }
    pub fn check_box(&self, item: &K, hovered: bool) -> CheckBox {
        match (self.items.contains(item), hovered) {
            (true, _) => CheckBox::Checked,
            (_, true) => CheckBox::Empty,
            _ => CheckBox::Hidden,
        }
    }
    /// A click on the item at `i` of the list, which is given in the order shown.
    /// Only a plain click and Shift change other items than that one.
    pub fn click(&mut self, list: &[K], i: usize, click: Click) {
        let Some(k) = list.get(i) else { return };
        let (ctrl, shift) = match click {
            Click::CheckBox => (true, false),
            Click::Item { ctrl, shift } => (ctrl, shift),
        };
        if !ctrl {
            self.items.clear();
        }
        // Nothing clicked yet: from the first item, as Windows' list does.
        let from = self.anchor.as_ref().map_or(Some(0), |a| list.iter().position(|x| x == a));
        if shift && let Some(a) = from {
            self.items.extend(list[a.min(i)..=a.max(i)].iter().cloned());
            return;
        }
        self.anchor = Some(k.clone());
        // With the anchor gone from the list, Shift selects just the item.
        if shift || !self.items.remove(k) {
            self.items.insert(k.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CheckBox::*;
    const LIST: [&str; 6] = ["a", "b", "c", "d", "e", "f"];
    const PLAIN: Click = Click::Item { ctrl: false, shift: false };
    const CTRL: Click = Click::Item { ctrl: true, shift: false };
    const SHIFT: Click = Click::Item { ctrl: false, shift: true };
    const CTRL_SHIFT: Click = Click::Item { ctrl: true, shift: true };

    fn with(items: &str) -> Selection<&str> {
        let mut s = Selection::default();
        s.replace(items.split_terminator(' '));
        s
    }
    /// What is selected after clicking the item named, in the order of the names.
    fn after<'a>(s: &mut Selection<&'a str>, list: &[&'a str], item: &str, click: Click) -> String {
        s.click(list, list.iter().position(|x| *x == item).unwrap(), click);
        let mut v: Vec<&str> = s.items().iter().copied().collect();
        v.sort();
        v.join(" ")
    }

    #[test]
    fn a_check_box_shows_only_on_hovered_and_selected_items() {
        let s = with("b c");
        assert_eq!(s.check_box(&"a", false), Hidden);
        assert_eq!(s.check_box(&"a", true), Empty);
        assert_eq!(s.check_box(&"b", false), Checked);
        assert_eq!(s.check_box(&"b", true), Checked);
    }
    #[test]
    fn an_empty_check_box_adds_just_its_item() {
        let mut s = with("a c");
        assert_eq!(after(&mut s, &LIST, "e", Click::CheckBox), "a c e");
        assert_eq!(s.check_box(&"e", false), Checked);
    }
    #[test]
    fn a_checked_check_box_removes_just_its_item() {
        let mut s = with("a c e");
        assert_eq!(after(&mut s, &LIST, "c", Click::CheckBox), "a e");
        assert_eq!(s.check_box(&"c", true), Empty);
        assert_eq!(s.check_box(&"c", false), Hidden);
    }
    #[test]
    fn clicks_elsewhere_on_an_item_follow_explorer() {
        let mut s = with("a c");
        assert_eq!(after(&mut s, &LIST, "e", CTRL), "a c e");
        assert_eq!(after(&mut s, &LIST, "c", CTRL), "a e");
        assert_eq!(after(&mut s, &LIST, "a", PLAIN), "a", "a selected item too");
        assert_eq!(after(&mut s, &LIST, "d", PLAIN), "d");
    }
    #[test]
    fn shift_selects_from_the_anchor() {
        let mut s = with("f");
        after(&mut s, &LIST, "c", PLAIN);
        assert_eq!(after(&mut s, &LIST, "e", SHIFT), "c d e");
        assert_eq!(after(&mut s, &LIST, "a", SHIFT), "a b c", "the anchor stays");
        after(&mut s, &LIST, "e", CTRL);
        assert_eq!(after(&mut s, &LIST, "d", SHIFT), "d e", "Ctrl+click moves the anchor");
    }
    #[test]
    fn shift_starts_at_the_first_item_when_nothing_was_clicked() {
        assert_eq!(after(&mut with(""), &LIST, "c", SHIFT), "a b c");
        assert_eq!(after(&mut with("f"), &LIST, "b", CTRL_SHIFT), "a b f");
    }
    #[test]
    fn ctrl_and_shift_add_the_range() {
        let mut s = with("a");
        after(&mut s, &LIST, "c", CTRL);
        assert_eq!(after(&mut s, &LIST, "e", CTRL_SHIFT), "a c d e");
    }
    #[test]
    fn shift_starts_at_the_last_check_box_clicked() {
        let mut s = with("a f");
        after(&mut s, &LIST, "b", Click::CheckBox);
        assert_eq!(after(&mut s, &LIST, "d", SHIFT), "b c d");
        after(&mut s, &LIST, "c", Click::CheckBox);
        assert_eq!(after(&mut s, &LIST, "e", SHIFT), "c d e", "unchecking counts too");
    }
    #[test]
    fn a_range_follows_the_order_shown_now() {
        let mut s = with("");
        after(&mut s, &LIST, "b", PLAIN);
        s.replace(LIST);
        assert_eq!(after(&mut s, &["f", "b", "a", "e", "d", "c"], "e", SHIFT), "a b e", "sorted, after Select all");
        assert_eq!(after(&mut s, &["a", "c", "d", "e"], "d", SHIFT), "d", "the anchor is gone");
        assert_eq!(after(&mut s, &["a", "c", "d", "e"], "a", SHIFT), "a c d", "and is now there");
    }
    #[test]
    fn a_click_past_the_end_does_nothing() {
        let mut s = with("a b");
        s.click(&LIST, 6, PLAIN);
        assert_eq!(s.items().len(), 2);
    }
}
