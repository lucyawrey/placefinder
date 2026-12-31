//! A card with the agent's questions: answers to pick, and fields to type in.

use std::collections::BTreeMap;

use agent_client_protocol::v1::schema::{
    ContentBlock, ElicitationAcceptAction, ElicitationAction, ElicitationContentValue as Content,
    ElicitationPropertySchema as Property, ElicitationSchema, EnumOption, MultiSelectItems,
    ToolCall, ToolCallContent,
};
use place::Text;
use ui::{Align, Color as Token, Element, Id, Kind, Length, Position, Space, TextSize, Tree};

use super::connection::Form;
use super::{across, card_button, column, growing, room, words};
use crate::nav::change;

/// What Claude Code's adapter ends the name of a question's own text field with.
const CUSTOM: &str = "_custom";

/// The longest description, in characters, that fits beside another answer.
const LONGEST_BESIDE: usize = 30;

pub struct Questions {
    form: Form,
    questions: Vec<Question>,
    send: Id,
    skip: Id,
}

struct Question {
    name: String,
    required: bool,
    several: bool,
    choices: Vec<Choice>,
    input: Option<Input>,
}

struct Choice {
    frame: Id,
    row: Id,
    mark: Id,
    value: String,
    picked: bool,
}

struct Input {
    name: String,
    id: Id,
    hint: Id,
}

/// What one field asks for: whether several answers can be picked, and which. A field to type in has
/// none.
fn choices(property: &Property) -> Option<(bool, Vec<EnumOption>)> {
    let plain = |values: &Vec<String>| values.iter().map(|v| EnumOption::new(v, v)).collect();
    match property {
        Property::String(it) => {
            let listed = it.one_of.clone();
            let listed = listed.or(it.enum_values.as_ref().map(plain));
            Some((false, listed.unwrap_or_default()))
        }
        Property::Array(it) => match &it.items {
            MultiSelectItems::Titled(items) => Some((true, items.options.clone())),
            MultiSelectItems::String(items) => Some((true, plain(&items.values))),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the card can show every field of a form.
pub fn can_show(schema: &ElicitationSchema) -> bool {
    schema.properties.values().all(|it| choices(it).is_some())
}

fn heading(property: &Property) -> (Option<String>, Option<String>) {
    match property {
        Property::String(it) => (it.title.clone(), it.description.clone()),
        Property::Array(it) => (it.title.clone(), it.description.clone()),
        _ => (None, None),
    }
}

fn bold(text: &str) -> Element {
    Element {
        bold: Some(true),
        ..words(text)
    }
}

fn small(text: &str) -> Element {
    Element {
        color: Some(Token::Muted),
        font_size: Some(TextSize::S),
        ..words(text)
    }
}

impl Questions {
    pub fn add(tree: &mut Tree, card: Id, form: Form) -> Questions {
        let fields = &form.schema.properties;
        let custom = |name: &str| format!("{name}{CUSTOM}");
        // Claude's own questions say everything in their fields, or in the message if there's one.
        let own = !fields.is_empty()
            && (fields.keys()).all(|name| {
                let of = name.strip_suffix(CUSTOM);
                of.is_some_and(|of| fields.contains_key(of)) || fields.contains_key(&custom(name))
            });
        if !own {
            tree.append(card, bold(&form.message));
        }
        let required = form.schema.required.as_deref().unwrap_or_default();
        let mut questions = Vec::new();
        for (name, property) in fields {
            if own && name.ends_with(CUSTOM) {
                continue;
            }
            let (several, options) = choices(property).unwrap_or_default();
            let holder = tree.append(card, column());
            let (title, description) = heading(property);
            if own {
                tree.append(
                    holder,
                    bold(description.as_deref().unwrap_or(&form.message)),
                );
            } else {
                tree.append(holder, bold(title.as_deref().unwrap_or(name)));
                if let Some(description) = description {
                    tree.append(holder, small(&description));
                }
            }
            let input = match (own, options.is_empty()) {
                (true, _) => Some(custom(name)),
                (false, true) => Some(name.clone()),
                (false, false) => None,
            };
            let choices = add_choices(tree, holder, several, options);
            questions.push(Question {
                name: name.clone(),
                required: required.contains(name),
                several,
                choices,
                input: input.map(|name| Input::add(tree, holder, name, own)),
            });
        }
        let buttons = tree.append(
            card,
            Element {
                gap: Some(Space::S),
                ..across()
            },
        );
        let send = card_button(tree, buttons, true, Text::send_answers.get().into());
        let skip = card_button(tree, buttons, false, Text::skip_question.get().into());
        let it = Questions {
            form,
            questions,
            send,
            skip,
        };
        it.draw(tree);
        it
    }

    pub fn answer(self, action: ElicitationAction) {
        self.form.answer(action);
    }

    /// Picks an answer, or gives back what to answer with.
    pub fn press(&mut self, tree: &mut Tree, pressed: Id) -> Option<ElicitationAction> {
        if pressed == self.skip {
            return Some(ElicitationAction::Decline);
        }
        if pressed == self.send {
            return Some(self.answers(tree));
        }
        for question in &mut self.questions {
            let Some(at) = question.choices.iter().position(|it| it.row == pressed) else {
                continue;
            };
            let was = question.choices[at].picked;
            if !question.several {
                question.choices.iter_mut().for_each(|it| it.picked = false);
            }
            question.choices[at].picked = !was;
        }
        self.draw(tree);
        None
    }

    /// Enter in a field sends the answers, unless a question still has none.
    pub fn submit(&self, tree: &Tree, field: Id) -> Option<ElicitationAction> {
        let mut inputs = self.questions.iter().filter_map(|it| it.input.as_ref());
        let ours = inputs.any(|input| input.id == field);
        let done = ours && self.questions.iter().all(|it| it.answered(tree));
        done.then(|| self.answers(tree))
    }

    pub fn draw(&self, tree: &mut Tree) {
        for question in &self.questions {
            for choice in &question.choices {
                let (fill, line) = match choice.picked {
                    true => (Token::Raised, Token::Accent),
                    false => (Token::Background, Token::Line),
                };
                change(tree, choice.frame, |e| {
                    (e.background, e.border_color) = (Some(fill), Some(line));
                });
                let (fill, line) = match choice.picked {
                    true => (Token::Accent, Token::Accent),
                    false => (Token::Clear, Token::Muted),
                };
                change(tree, choice.mark, |e| {
                    (e.background, e.border_color) = (Some(fill), Some(line));
                });
            }
            if let Some(input) = &question.input {
                let typed = !tree.element(input.id).value.text().is_empty();
                change(tree, input.hint, |e| e.hidden = typed);
            }
        }
        let answered = |question: &Question| question.answered(tree);
        let ready = (self.questions.iter()).all(|it| !it.required || answered(it))
            && (self.questions.is_empty() || self.questions.iter().any(answered));
        change(tree, self.send, |e| e.disabled = !ready);
    }

    fn answers(&self, tree: &Tree) -> ElicitationAction {
        let mut content = BTreeMap::new();
        for question in &self.questions {
            let picked = question.choices.iter().filter(|it| it.picked);
            let mut picked: Vec<_> = picked.map(|it| it.value.clone()).collect();
            if question.several {
                content.insert(question.name.clone(), Content::StringArray(picked));
            } else if let Some(picked) = picked.pop() {
                content.insert(question.name.clone(), Content::String(picked));
            }
            if let Some((input, typed)) = question.typed(tree) {
                content.insert(input.name.clone(), Content::String(typed.into()));
            }
        }
        ElicitationAcceptAction::new().content(content).into()
    }
}

impl Question {
    fn typed<'a>(&self, tree: &'a Tree) -> Option<(&Input, &'a str)> {
        let input = self.input.as_ref()?;
        let typed = tree.element(input.id).value.text().trim();
        (!typed.is_empty()).then_some((input, typed))
    }

    fn answered(&self, tree: &Tree) -> bool {
        self.choices.iter().any(|it| it.picked) || self.typed(tree).is_some()
    }
}

impl Input {
    fn add(tree: &mut Tree, holder: Id, name: String, own: bool) -> Input {
        let frame = tree.append(
            holder,
            Element {
                background: Some(Token::Background),
                border: Some(Space::Px(1.0)),
                border_color: Some(Token::Line),
                radius: Some(Space::Px(12.0)),
                ..Element::new(Kind::Box)
            },
        );
        let text = if own { Text::own_answer.get() } else { "" };
        let hint = tree.append(
            frame,
            Element {
                position: Some(Position::Absolute),
                top: Some(Length::Px(8.0)),
                left: Some(Length::Px(8.0)),
                color: Some(Token::Muted),
                ..words(text)
            },
        );
        let id = tree.append(
            frame,
            Element {
                lines: 4,
                background: Some(Token::Clear),
                radius: Some(Space::Px(12.0)),
                ..Element::new(Kind::TextInput)
            },
        );
        Input { name, id, hint }
    }
}

fn add_choices(
    tree: &mut Tree,
    holder: Id,
    several: bool,
    options: Vec<EnumOption>,
) -> Vec<Choice> {
    let fits = |text: &str| text.chars().count() <= LONGEST_BESIDE;
    let beside = (options.iter())
        .all(|it| fits(&it.title) && fits(it.description.as_deref().unwrap_or_default()));
    let mut line = holder;
    let mut added = Vec::new();
    for (at, option) in options.iter().enumerate() {
        if beside && at % 2 == 0 {
            line = tree.append(
                holder,
                Element {
                    gap: Some(Space::S),
                    ..across()
                },
            );
        }
        let frame = tree.append(
            line,
            Element {
                grow: beside,
                border: Some(Space::Px(1.0)),
                radius: Some(Space::Px(12.0)),
                ..Element::new(Kind::Box)
            },
        );
        let row = tree.append(
            frame,
            Element {
                pressable: true,
                focusable: true,
                quiet: true,
                gap: Some(Space::M),
                padding: Some(Space::S),
                radius: Some(Space::Px(11.0)),
                align: Some(Align::Center),
                ..across()
            },
        );
        tree.append(row, Element::new(Kind::Box));
        let mark = tree.append(
            row,
            Element {
                border: Some(Space::Px(1.0)),
                radius: Some(Space::Px(if several { 4.0 } else { 8.0 })),
                ..room(16.0, 16.0)
            },
        );
        let says = tree.append(row, growing());
        tree.append(says, bold(&option.title));
        if let Some(description) = &option.description {
            tree.append(says, small(description));
        }
        added.push(Choice {
            frame,
            row,
            mark,
            value: option.value.clone(),
            picked: false,
        });
    }
    // As wide as the ones above it.
    if beside && options.len() % 2 == 1 && options.len() > 1 {
        tree.append(line, growing());
    }
    added
}

/// Shows what the person answered, once the agent's tool says it. Gives back whether it did.
pub fn add_answers(tree: &mut Tree, holder: Id, call: &ToolCall) -> bool {
    let answers = answers_in(call).unwrap_or_default();
    if answers.is_empty() {
        return false;
    }
    let holder = tree.append(
        holder,
        Element {
            padding: Some(Space::M),
            ..column()
        },
    );
    for (question, answer) in &answers {
        let both = tree.append(holder, Element::new(Kind::Box));
        tree.append(both, small(question));
        let answer = Element {
            color: Some(Token::Foreground),
            ..words(answer)
        };
        tree.append(both, answer);
    }
    true
}

/// Each question that was answered, and the answer. The tool only says them in a sentence for the
/// agent: `"question"="answer" notes: a note, "question"="answer". Read the answers`.
fn answers_in(call: &ToolCall) -> Option<Vec<(String, String)>> {
    let said = call.content.iter().find_map(|content| match content {
        ToolCallContent::Content(content) => match &content.content {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        },
        _ => None,
    })?;
    let questions = call.raw_input.as_ref()?.get("questions")?.as_array()?;
    let questions = questions.iter().filter_map(|it| it["question"].as_str());
    let mut starts: Vec<_> = questions
        .filter_map(|question| {
            let before = format!("\"{question}\"=\"");
            let at = said.find(&before)?;
            Some((question, at, at + before.len()))
        })
        .collect();
    starts.sort_by_key(|(_, at, _)| *at);
    let last = said.rfind(". Read the answers").unwrap_or(said.len());
    let ends = starts.iter().skip(1).map(|(_, at, _)| at - ", ".len());
    let ends: Vec<_> = ends.chain([last]).collect();
    let answers = starts
        .iter()
        .zip(ends)
        .filter_map(|((question, _, from), to)| {
            let answer = said.get(*from..to)?;
            let answer = match answer.split_once("\" notes: ") {
                Some((picked, note)) => format!("{picked}\n{note}"),
                None => answer.trim_end_matches('"').into(),
            };
            Some((question.to_string(), answer))
        });
    Some(answers.collect())
}

#[cfg(test)]
mod tests {
    use rmcp::serde_json::json;

    use super::*;

    #[test]
    fn finds_each_answer_and_its_note_in_what_the_tool_says() {
        let said = "The user answered: \"Which, \"one\"?\"=\"A well\" notes: with a frog, \
                    \"What else?\"=\"Moss, Ferns\". Read the answers carefully.";
        let questions = ["Which, \"one\"?", "Skipped?", "What else?"];
        let questions = questions.map(|question| json!({ "question": question }));
        let call = ToolCall::new("call", "")
            .raw_input(json!({ "questions": questions }))
            .content(vec![said.into()]);
        let expected = [
            ("Which, \"one\"?".into(), "A well\nwith a frog".into()),
            ("What else?".into(), "Moss, Ferns".into()),
        ];
        assert_eq!(answers_in(&call).unwrap(), expected);
    }
}
