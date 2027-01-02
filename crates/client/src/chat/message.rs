//! What the agent's messages and file changes look like as text.

use std::borrow::Cow;
use std::path::Path;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// How a piece of text looks.
#[derive(Clone, Debug, PartialEq)]
pub enum Style {
    Plain,
    Bold,
    Code,
    /// Goes to a Place.
    Link(String),
}

pub type Spans = Vec<(Style, String)>;

/// A part of a message that's drawn on its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Spans),
    /// With its level, from 1 for the largest.
    Heading(u8, Spans),
    Quote(Spans),
    /// Part of a list's item: how many lists that one is in, its bullet or number if this is its
    /// start, and its text.
    Item(usize, String, Spans),
    Code(String),
    /// Rows of cells. The first has the columns' names.
    Table(Vec<Vec<Spans>>),
    /// The path of a file on this computer, and what it shows.
    Picture(String, String),
    Line,
}

const FENCE: &str = "```";

/// Splits Markdown into blocks. What can't be shown, such as italics, is plain text. While the message
/// is `growing`, it leaves out a table that isn't one yet, and marks whose text is still to come.
pub fn blocks(text: &str, growing: bool) -> Vec<Block> {
    let text = &*match growing {
        true => ended(text),
        false => text.into(),
    };
    let mut blocks = Vec::new();
    let mut spans: Spans = Vec::new();
    // The next number of each list around, or `None` for bullets.
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut marker = String::new();
    let mut code: Option<String> = None;
    let mut rows: Vec<Vec<Spans>> = Vec::new();
    let (mut bold, mut quotes) = (0, 0);
    let mut link: Option<String> = None;
    let mut picture: Option<(String, String)> = None;
    let options = Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(text, options) {
        let ends_text = matches!(
            &event,
            Event::End(TagEnd::Paragraph | TagEnd::Item)
                | Event::Start(Tag::List(_) | Tag::CodeBlock(_) | Tag::Paragraph)
        ) || matches!(&event, Event::Start(Tag::Image { dest_url, .. })
            if rows.is_empty() && is_file(dest_url));
        if ends_text && !spans.is_empty() {
            let spans = std::mem::take(&mut spans);
            blocks.push(match lists.len() {
                0 if quotes > 0 => Block::Quote(spans),
                0 => Block::Paragraph(spans),
                deep => Block::Item(deep, std::mem::take(&mut marker), spans),
            });
        }
        match event {
            Event::Text(text) if let Some((_, alt)) = &mut picture => alt.push_str(&text),
            Event::Text(text) => match (&mut code, &link) {
                (Some(code), _) => code.push_str(&text),
                (_, Some(to)) if is_place(to) => {
                    add(&mut spans, Style::Link(to.clone()), &text);
                }
                _ if bold > 0 => add(&mut spans, Style::Bold, &text),
                _ => add(&mut spans, Style::Plain, &text),
            },
            Event::Code(text) => add(&mut spans, Style::Code, &text),
            Event::Html(text) | Event::InlineHtml(text) => add(&mut spans, Style::Plain, &text),
            Event::SoftBreak | Event::HardBreak if spans.is_empty() => {}
            Event::SoftBreak | Event::HardBreak => add(&mut spans, Style::Plain, "\n"),
            Event::TaskListMarker(done) => marker = if done { "[x]" } else { "[ ]" }.into(),
            Event::Rule => blocks.push(Block::Line),
            Event::Start(tag) => match tag {
                Tag::Strong => bold += 1,
                Tag::BlockQuote(_) => quotes += 1,
                Tag::List(first) => lists.push(first),
                Tag::Item => {
                    marker = match lists.last_mut() {
                        Some(Some(number)) => {
                            *number += 1;
                            format!("{}.", *number - 1)
                        }
                        _ => "•".into(),
                    }
                }
                Tag::CodeBlock(_) => code = Some(String::new()),
                Tag::Image { dest_url, .. } if rows.is_empty() && is_file(&dest_url) => {
                    picture = Some((dest_url.to_string(), String::new()));
                }
                Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                    link = Some(dest_url.to_string());
                }
                Tag::TableHead | Tag::TableRow => rows.push(Vec::new()),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Strong => bold -= 1,
                TagEnd::BlockQuote(_) => quotes -= 1,
                TagEnd::List(_) => _ = lists.pop(),
                TagEnd::Heading(level) => {
                    blocks.push(Block::Heading(level as u8, std::mem::take(&mut spans)));
                }
                TagEnd::HtmlBlock if !spans.is_empty() => {
                    blocks.push(Block::Paragraph(std::mem::take(&mut spans)));
                }
                TagEnd::CodeBlock => {
                    let code = code.take().unwrap_or_default();
                    blocks.push(Block::Code(code.trim_end_matches('\n').into()));
                }
                TagEnd::Image if let Some((path, alt)) = picture.take() => {
                    blocks.push(Block::Picture(path, alt));
                }
                // The app doesn't open other links, so their address can be copied.
                TagEnd::Link | TagEnd::Image => {
                    let to = link.take().unwrap_or_default();
                    let said = spans.last().is_some_and(|(_, text)| text.ends_with(&*to));
                    if !is_place(&to) && !said {
                        add(&mut spans, Style::Plain, &format!(" ({to})"));
                    }
                }
                TagEnd::TableCell => {
                    let row = rows.last_mut().expect("a cell is in a row");
                    row.push(std::mem::take(&mut spans));
                }
                TagEnd::Table => blocks.push(Block::Table(std::mem::take(&mut rows))),
                _ => {}
            },
            _ => {}
        }
    }
    let half_table =
        |block: &Block| matches!(block, Block::Paragraph(spans) if spans[0].1.starts_with('|'));
    if growing && blocks.last().is_some_and(half_table) {
        blocks.pop();
    }
    blocks
}

/// Whether an address is a file on this computer. Two slashes start one on another computer in Windows.
fn is_file(address: &str) -> bool {
    Path::new(address).is_absolute() && !address.starts_with("//") && !address.starts_with(r"\\")
}

/// Whether an address is a Place's, and not another file's or a website's.
fn is_place(address: &str) -> bool {
    let folder = Path::new(address.split('#').next().unwrap_or_default());
    let has = |manifest| folder.join(manifest).is_file();
    address.starts_with("place://")
        || is_file(address) && (has(place::MANIFEST) || has(place::MANIFEST_JSON))
}

/// Ends the bold and code that a growing text is in the middle of, so it looks right from its first
/// letter instead of changing once the end comes in.
fn ended(text: &str) -> Cow<'_, str> {
    let start = text.rfind('\n').map_or(0, |at| at + 1);
    let marks = |c: char| c.is_ascii_digit() || " \t#*-+`>.)".contains(c);
    let line = &text[start..];
    let half_picture = line.starts_with("![") && !line.contains(')');
    let text = match half_picture || line.chars().all(marks) {
        true => &text[..start],
        false => text,
    };
    let fences = text.lines().filter(|l| l.trim_start().starts_with(FENCE));
    if fences.count() % 2 == 1 {
        return text.into();
    }
    let text = text.trim_end_matches(['*', '`']).trim_end();
    let paragraph = text.rfind("\n\n").map_or(text, |at| &text[at..]);
    let pieces: Vec<_> = paragraph.split('`').collect();
    let bolds: usize = (pieces.iter().step_by(2).map(|t| t.matches("**").count())).sum();
    let code = if pieces.len() % 2 == 0 { "`" } else { "" };
    let bold = if bolds % 2 == 1 { "**" } else { "" };
    format!("{text}{code}{bold}").into()
}

/// Adds text to what comes before it if it looks the same.
fn add(spans: &mut Spans, style: Style, text: &str) {
    match spans.last_mut() {
        Some((last, before)) if *last == style => before.push_str(text),
        _ => spans.push((style, text.into())),
    }
}

/// What a tool's output says, without the code fence around it.
pub fn unfenced(text: &str) -> &str {
    let text = text.trim_end();
    let inside = (text.strip_prefix(FENCE))
        .and_then(|rest| rest.strip_suffix(FENCE))
        .and_then(|rest| rest.split_once('\n'));
    inside.map_or(text, |(_, inside)| inside.trim_end())
}

/// The lines a change takes out and puts in, without the ones that stay before and after them.
pub fn changed<'a>(old: &'a str, new: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
    let (mut old, mut new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    old.drain(..same);
    new.drain(..same);
    while !old.is_empty() && old.last() == new.last() {
        old.pop();
        new.pop();
    }
    (old, new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Spans {
        vec![(Style::Plain, text.into())]
    }

    fn item(depth: usize, marker: &str, text: &str) -> Block {
        Block::Item(depth, marker.into(), plain(text))
    }

    #[test]
    fn splits_paragraphs_lists_and_code() {
        let text = "One\ntwo.\n\n- a\n- b\n   1. c\n   2. d\n\n      more\n- [x] e\n\n```rust\nlet x;\n\n- y\n```\nEnd";
        assert_eq!(
            blocks(text, false),
            [
                Block::Paragraph(plain("One\ntwo.")),
                item(1, "•", "a"),
                item(1, "•", "b"),
                item(2, "1.", "c"),
                item(2, "2.", "d"),
                item(2, "", "more"),
                item(1, "[x]", "e"),
                Block::Code("let x;\n\n- y".into()),
                Block::Paragraph(plain("End")),
            ]
        );
        // As it is while the rest is still being written.
        assert_eq!(blocks("```\nlet", true), [Block::Code("let".into())]);
    }

    #[test]
    fn reads_headings_quotes_lines_and_tables() {
        let text = "## Top\n> said\n\n---\n\n| a | b |\n|---|---|\n| 1 | |";
        assert_eq!(
            blocks(text, false),
            [
                Block::Heading(2, plain("Top")),
                Block::Quote(plain("said")),
                Block::Line,
                Block::Table(vec![vec![plain("a"), plain("b")], vec![plain("1"), vec![]]]),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn pictures_on_this_computer_stand_alone_and_others_are_text() {
        let picture = || Block::Picture("/a b.png".into(), "Two rings".into());
        assert_eq!(
            blocks("Look:\n![Two rings](</a b.png>)\nNice", false),
            [
                Block::Paragraph(plain("Look:\n")),
                picture(),
                Block::Paragraph(plain("Nice")),
            ]
        );
        assert_eq!(blocks("- ![Two rings](</a b.png>)", false), [picture()]);
        assert_eq!(blocks("![Two rings](</a b", true), []);
        for to in ["https://a.b/c.png", "//a/c.png", "c.png"] {
            let text = Block::Paragraph(plain(&format!("x ({to})")));
            assert_eq!(blocks(&format!("![x]({to})"), false), [text]);
        }
    }

    #[test]
    fn links_to_places_in_folders_and_not_to_other_folders() {
        let folder = std::env::temp_dir().join("placefinder linked place");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(place::MANIFEST), "").unwrap();
        let link = |to: &str| blocks(&format!("[x](<{to}>)"), false);
        let place = format!("{}#home", folder.display());
        let linked = vec![(Style::Link(place.clone()), "x".to_string())];
        assert_eq!(link(&place), [Block::Paragraph(linked)]);
        let other = folder.join("other").display().to_string();
        let text = plain(&format!("x ({other})"));
        assert_eq!(link(&other), [Block::Paragraph(text)]);
    }

    #[test]
    fn a_table_shows_once_its_a_table() {
        let text = "Here:\n\n| a | b |\n|---|---|\n| 1 | 2 |";
        let whole = "Here:\n\n| a | b |\n|---|---|".len();
        for end in 0..=text.len() {
            let shown = blocks(&text[..end], true);
            let table = matches!(shown.last(), Some(Block::Table(_)));
            assert!(end < whole || table, "{shown:?}");
            assert!(table || shown.len() <= 1, "{shown:?}");
        }
    }

    #[test]
    fn a_growing_message_never_shows_its_marks() {
        let text = "Some **bold and `code` words** here\n\n- An `item`\n\n## Title\n\nThe **end**.";
        for (end, _) in text.char_indices() {
            for block in blocks(&text[..end], true) {
                let (Block::Paragraph(spans) | Block::Heading(_, spans) | Block::Item(_, _, spans)) =
                    block
                else {
                    panic!("{block:?}");
                };
                let shown: String = spans.into_iter().map(|(_, text)| text).collect();
                assert!(!shown.contains(['*', '`', '#', '-']), "{shown}");
            }
        }
    }

    #[test]
    fn marks_bold_code_and_links_to_places_and_leaves_the_rest() {
        let spans = |text| match &blocks(text, false)[..] {
            [Block::Paragraph(spans)] => spans.clone(),
            blocks => panic!("{blocks:?}"),
        };
        let bold = (Style::Bold, "b".to_string());
        let code = (Style::Code, "**c**".to_string());
        let space = || (Style::Plain, " ".to_string());
        let link = |to: &str| (Style::Link(to.into()), "x".to_string());
        assert_eq!(
            spans("**b** `**c**` [x](place://a)"),
            [bold, space(), code, space(), link("place://a")]
        );
        assert_eq!(spans("[x](https://a.b)"), plain("x (https://a.b)"));
        assert_eq!(spans("<https://a.b>"), plain("https://a.b"));
        assert_eq!(spans("*a* <b>"), plain("a <b>"));
        for text in ["2 * 3 * 4", "an `open", "**open"] {
            assert_eq!(spans(text), plain(text));
        }
    }

    #[test]
    fn finds_what_a_change_takes_out_and_puts_in() {
        assert_eq!(
            changed("a\nb\nc", "a\nx\ny\nc"),
            (vec!["b"], vec!["x", "y"])
        );
        assert_eq!(changed("a\na", "a\na\na"), (vec![], vec!["a"]));
    }

    #[test]
    fn takes_the_fence_off_a_tools_output() {
        assert_eq!(unfenced("```console\nhi\n```\n"), "hi");
        assert_eq!(unfenced("no fence\n"), "no fence");
    }
}
