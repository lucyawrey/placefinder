use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, TextEdit};
use ui::{Color as Token, Drawn, Element, Font, IconName, Id, Kind, Tree};

use crate::top_bar::{change, find};

/// Places to pick from, on a list that a text input grows down to show while it has focus.
#[derive(Component)]
pub struct Suggestions {
    input: Id,
    list: Id,
    rows: Vec<Row>,
    pub shown: Vec<Suggestion>,
    /// The one Enter takes, instead of what's typed.
    pub picked: Option<usize>,
    /// Whether the arrow keys go around, rather than back to what's typed.
    around: bool,
}

#[derive(Clone, PartialEq)]
pub struct Suggestion {
    name: String,
    pub address: String,
    /// The address as it's shown.
    short: String,
    icon: IconName,
}

/// The elements that show one suggestion.
struct Row {
    row: Id,
    icon: Id,
    name: Id,
    address: Id,
}

/// Lighter than `Muted`, which is hard to read in the addresses' small, thin letters.
pub const ADDRESS: Token = Token::Rgb(203, 208, 196);
const MOST_SUGGESTED: usize = 5;
/// A longer name of a Place is cut short, in characters.
pub const LONGEST_NAME: usize = 28;

impl Suggestion {
    /// `room` is how many of the address's characters fit without a name.
    pub fn new(name: &str, address: String, shown: &str, room: usize, icon: IconName) -> Self {
        // The name's bold letters are wider.
        let room = room - name.chars().count().min(LONGEST_NAME) * 6 / 5;
        Suggestion {
            short: short(shown, room),
            name: short(name, LONGEST_NAME),
            address,
            icon,
        }
    }
}

impl Suggestions {
    /// Adds the rows to the element `list`, for the text input `input`. `height` is a row's, in
    /// logical pixels.
    pub fn add(tree: &mut Tree, input: &str, list: &str, height: f32) -> Self {
        let (input, list) = (find(tree, input), find(tree, list));
        Suggestions {
            input,
            list,
            rows: (0..MOST_SUGGESTED)
                .map(|_| add_row(tree, list, height))
                .collect(),
            shown: Vec::new(),
            picked: None,
            around: false,
        }
    }

    /// Whether the input or a suggestion has focus.
    pub fn focused(&self, drawn: &Drawn, focus: &InputFocus) -> bool {
        focus.get().is_some_and(|focused| {
            (self.rows.iter().map(|r| r.row))
                .chain([self.input])
                .any(|id| drawn.entity(id) == Some(focused))
        })
    }

    /// Picks the first suggestion, or what's typed.
    pub fn pick_first(&mut self, first: bool) {
        self.picked = first.then_some(0);
        self.around = first;
    }

    /// The address picked with the keys.
    pub fn picked(&self) -> Option<&str> {
        Some(&self.shown.get(self.picked?)?.address)
    }

    /// The address on a pressed row.
    pub fn pressed(&self, row: Id) -> Option<&str> {
        let at = self.rows.iter().position(|r| r.row == row)?;
        Some(&self.shown.get(at)?.address)
    }

    /// Shows the first of these, or no list when there are none.
    pub fn show(&mut self, tree: &mut Tree, mut suggested: Vec<Suggestion>) {
        suggested.truncate(MOST_SUGGESTED);
        change(tree, self.list, |e| e.hidden = suggested.is_empty());
        for (at, row) in self.rows.iter().enumerate() {
            let suggestion = suggested.get(at);
            let picked = self.picked == Some(at);
            change(tree, row.row, |e| {
                e.hidden = suggestion.is_none();
                e.background = picked.then_some(Token::Raised);
            });
            if let Some(suggestion) = suggestion {
                change(tree, row.icon, |e| {
                    e.icon = Some(suggestion.icon);
                    e.color = Some(match picked {
                        true => Token::Accent,
                        false => Token::Muted,
                    });
                });
                change(tree, row.name, |e| e.text = suggestion.name.clone());
                change(tree, row.address, |e| e.text = suggestion.short.clone());
            }
        }
        if suggested.is_empty() {
            self.picked = None;
        }
        self.shown = suggested;
    }
}

/// The up and down arrows move through the suggestions, and past their ends to what's typed.
pub fn pick(
    mut keys: MessageReader<KeyboardInput>,
    mut lists: Query<(&Drawn, &mut Suggestions)>,
    focus: Res<InputFocus>,
    mut inputs: Query<&mut EditableText>,
) {
    for key in keys.read().filter(|key| key.state.is_pressed()) {
        let down = match key.logical_key {
            Key::ArrowDown => true,
            Key::ArrowUp => false,
            _ => continue,
        };
        for (drawn, mut list) in &mut lists {
            let input = drawn.entity(list.input);
            if list.shown.is_empty() || input.is_none() || focus.get() != input {
                continue;
            }
            let last = list.shown.len() - 1;
            let end = if down { 0 } else { last };
            let next = match list.picked {
                None => Some(end),
                Some(at) if down => (at < last).then_some(at + 1),
                Some(at) => at.checked_sub(1),
            };
            list.picked = next.or(list.around.then_some(end));
            // The text input moves its caret to the start for the up arrow.
            if let Some(mut input) = input.and_then(|input| inputs.get_mut(input).ok()) {
                input.queue_edit(TextEdit::TextEnd(false));
            }
        }
    }
}

fn add_row(tree: &mut Tree, list: Id, height: f32) -> Row {
    use ui::{Align, Direction, Length, Space, TextSize};
    let row = tree.append(
        list,
        Element {
            pressable: true,
            focusable: true,
            quiet: true,
            direction: Some(Direction::Horizontal),
            align: Some(Align::Center),
            gap: Some(Space::M),
            padding: Some(Space::Px(height / 6.0)),
            height: Some(Length::Px(height)),
            radius: Some(Space::Px(height / 3.0)),
            ..Element::new(Kind::Box)
        },
    );
    let icon = tree.append(
        row,
        Element {
            icon: Some(IconName::Clock),
            font_size: Some(TextSize::Px(18.0)),
            ..Element::new(Kind::Icon)
        },
    );
    let name = tree.append(
        row,
        Element {
            bold: Some(true),
            ..Element::new(Kind::Text)
        },
    );
    let address = tree.append(
        row,
        Element {
            color: Some(ADDRESS),
            font: Some(Font::Mono),
            font_size: Some(TextSize::S),
            ..Element::new(Kind::Text)
        },
    );
    Row {
        row,
        icon,
        name,
        address,
    }
}

pub fn short(text: &str, longest: usize) -> String {
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}
