use std::io::ErrorKind;
use std::path::PathBuf;

use bevy::prelude::*;
use place::Address;

use crate::history::Named;
use crate::settings::replace;

/// The bookmarked Places, and spots in them, newest first.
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
}
