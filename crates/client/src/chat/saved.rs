use std::io::ErrorKind;
use std::path::PathBuf;

use bevy::prelude::*;

use crate::settings::replace;

/// The conversations made in Placefinder, newest first. The agent keeps what was said in them.
#[derive(Resource, Default)]
pub struct Chats {
    list: Vec<Saved>,
    /// `None` keeps them only until the app closes.
    file: Option<PathBuf>,
}

/// A conversation, kept as a line in a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    /// The agent's name for it.
    pub id: String,
    pub folder: PathBuf,
    pub title: String,
    pub archived: bool,
}

impl Saved {
    fn read(line: &str) -> Option<Self> {
        let mut parts = line.splitn(4, '\t');
        Some(Saved {
            id: parts.next()?.into(),
            archived: parts.next()? == "archived",
            folder: parts.next()?.into(),
            title: parts.next()?.into(),
        })
    }

    fn line(&self) -> String {
        let archived = if self.archived { "archived" } else { "" };
        let title = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        format!(
            "{}\t{archived}\t{}\t{title}\n",
            self.id,
            self.folder.display()
        )
    }
}

impl Chats {
    pub fn read() -> Self {
        let file = crate::folders::config().map(|folder| folder.join("chats.txt"));
        Self::read_from(file)
    }

    fn read_from(file: Option<PathBuf>) -> Self {
        let mut chats = Chats { file, ..default() };
        chats.edit(|_| {});
        chats
    }

    pub fn list(&self) -> &[Saved] {
        &self.list
    }

    pub fn get(&self, id: &str) -> Option<&Saved> {
        self.list.iter().find(|chat| chat.id == id)
    }

    /// Puts it first, in place of what was saved of it.
    pub fn put(&mut self, chat: Saved) {
        self.edit(|list| {
            list.retain(|other| other.id != chat.id);
            list.insert(0, chat);
        });
    }

    pub fn change(&mut self, id: &str, change: impl FnOnce(&mut Saved)) {
        self.edit(|list| {
            if let Some(chat) = list.iter_mut().find(|chat| chat.id == id) {
                change(chat);
            }
        });
    }

    pub fn remove(&mut self, id: &str) {
        self.edit(|list| list.retain(|chat| chat.id != id));
    }

    /// Changes them as they are in the file now, which another window may have changed.
    fn edit(&mut self, change: impl FnOnce(&mut Vec<Saved>)) {
        if let Some(file) = &self.file {
            match std::fs::read_to_string(file) {
                Ok(text) => self.list = text.lines().filter_map(Saved::read).collect(),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return error!("couldn't read {}: {e}", file.display()),
            }
        }
        let before = self.list.clone();
        change(&mut self.list);
        if let Some(file) = &self.file
            && self.list != before
        {
            let text: String = self.list.iter().map(Saved::line).collect();
            if let Err(e) = replace(file, &text) {
                error!("couldn't write {}: {e}", file.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chats_are_the_same_after_a_restart() {
        let folder = std::env::temp_dir().join(format!("placefinder-chats-{}", std::process::id()));
        let file = Some(folder.join("chats.txt"));
        let chat = |id: &str| Saved {
            id: id.into(),
            folder: "/home/me/my places".into(),
            title: format!("The {id}"),
            archived: false,
        };
        let mut chats = Chats::read_from(file.clone());
        for id in ["a", "b", "c", "a"] {
            chats.put(chat(id));
        }
        chats.change("b", |chat| chat.archived = true);
        chats.remove("c");
        let archived = Saved {
            archived: true,
            ..chat("b")
        };
        assert_eq!(Chats::read_from(file).list(), [chat("a"), archived]);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
