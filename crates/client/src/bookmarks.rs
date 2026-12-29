use std::io::ErrorKind;
use std::path::PathBuf;

use bevy::prelude::*;
use place::Address;

use crate::history::Named;
use crate::settings::replace;

/// The bookmarked Places, and spots in them, in the player's order. New ones go first.
#[derive(Resource, Default)]
pub struct Bookmarks {
    list: Vec<Named>,
    text: String,
    /// `None` keeps them only until the app closes.
    file: Option<PathBuf>,
}

impl Bookmarks {
    pub fn read() -> Self {
        let file = crate::folders::config().map(|folder| folder.join("bookmarks.txt"));
        Self::read_from(file)
    }

    fn read_from(file: Option<PathBuf>) -> Self {
        let mut bookmarks = Bookmarks { file, ..default() };
        bookmarks.edit(|_| {});
        bookmarks
    }

    /// Each address once.
    pub fn list(&self) -> &[Named] {
        &self.list
    }

    pub fn has(&self, address: &Address) -> bool {
        self.list.iter().any(|b| b.address == *address)
    }

    pub fn add(&mut self, address: &Address, name: &str) {
        let bookmark = Named::new(address.clone(), name);
        self.edit(|text| *text = bookmark.line() + &without(text, address));
    }

    pub fn remove(&mut self, address: &Address) {
        self.edit(|text| *text = without(text, address));
    }

    pub fn position(&self, address: &Address) -> Option<usize> {
        self.list.iter().position(|b| b.address == *address)
    }

    /// Moves a bookmark to `position` in the list.
    pub fn place(&mut self, address: &Address, position: usize) {
        if self.position(address).is_none_or(|now| now == position) {
            return;
        }
        self.edit(|text| {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            let is_it = |line: &&str| Named::read(line).is_some_and(|b| b.address == *address);
            let Some(line) = text.split_inclusive('\n').find(is_it).map(String::from) else {
                return;
            };
            let rest = without(text, address);
            let mut before = Vec::new();
            let mut at = 0;
            for line in rest.split_inclusive('\n') {
                if let Some(other) = Named::read(line).filter(|b| !before.contains(&b.address)) {
                    if before.len() == position {
                        break;
                    }
                    before.push(other.address);
                }
                at += line.len();
            }
            *text = format!("{}{line}{}", &rest[..at], &rest[at..]);
        });
    }

    /// Changes the text as it is in the file now, which may have been changed by hand.
    fn edit(&mut self, change: impl FnOnce(&mut String)) {
        let mut text = self.text.clone();
        if let Some(file) = &self.file {
            text = match std::fs::read_to_string(file) {
                Ok(text) => text,
                Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
                Err(e) => return error!("couldn't read {}: {e}", file.display()),
            };
        }
        let before = text.clone();
        change(&mut text);
        if let Some(file) = &self.file
            && text != before
            && let Err(e) = replace(file, &text)
        {
            return error!("couldn't write {}: {e}", file.display());
        }
        self.list.clear();
        for bookmark in text.lines().filter_map(Named::read) {
            if !self.has(&bookmark.address) {
                self.list.push(bookmark);
            }
        }
        self.text = text;
    }
}

/// `text` without the lines for `address`.
fn without(text: &str, address: &Address) -> String {
    text.split_inclusive('\n')
        .filter(|line| Named::read(line).is_none_or(|b| b.address != *address))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_kept_beside_what_was_edited_by_hand() {
        let folder =
            std::env::temp_dir().join(format!("placefinder-bookmarks-{}", std::process::id()));
        let file = folder.join("bookmarks.txt");
        let address = |text| Address::parse(text).unwrap();
        let [x, door] = ["place://a.com/x", "place://a.com/x#door"].map(address);

        let mut bookmarks = Bookmarks::read_from(Some(file.clone()));
        bookmarks.add(&x, "The\tX");
        let by_hand = "a note\nplace://a.com/y\tMine\nplace://a.com/x\tAgain\n";
        let text = std::fs::read_to_string(&file).unwrap() + by_hand;
        std::fs::write(&file, text).unwrap();

        bookmarks.add(&door, "X");
        assert!(bookmarks.has(&door) && bookmarks.has(&x));
        bookmarks.remove(&x);
        assert!(!bookmarks.has(&x));

        let again = Bookmarks::read_from(Some(file.clone()));
        let text = std::fs::read_to_string(file).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        let names: Vec<_> = again.list().iter().map(|b| &*b.name).collect();
        assert_eq!(names, ["X", "Mine"]);
        assert_eq!(
            text,
            "place://a.com/x#door\tX\na note\nplace://a.com/y\tMine\n"
        );
    }

    #[test]
    fn moving_a_bookmark_keeps_the_other_lines_whole() {
        let line = |place: &str| format!("place://a.com/{place}\t{place}\n");
        let [a, b, c] = ["a", "b", "c"].map(line);
        let text = format!("{a}a note\n{b}{a}{}", c.trim_end());
        let moved = |place: &str, position| {
            let mut bookmarks = Bookmarks {
                text: text.clone(),
                ..default()
            };
            bookmarks.edit(|_| {});
            let address = Address::parse(&format!("place://a.com/{place}")).unwrap();
            bookmarks.place(&address, position);
            assert_eq!(bookmarks.position(&address), Some(position));
            bookmarks.text
        };
        assert_eq!(moved("a", 2), format!("a note\n{b}{c}{a}"));
        assert_eq!(moved("c", 0), format!("{c}{a}a note\n{b}{a}"));
        assert_eq!(moved("c", 1), format!("{a}a note\n{c}{b}{a}"));
        assert_eq!(moved("b", 1), text);
    }
}
