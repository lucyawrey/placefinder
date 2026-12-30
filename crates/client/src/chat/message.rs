//! What the agent's messages and file changes look like as text.

/// How a piece of text looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Plain,
    Bold,
    Code,
}

/// A part of a message that's drawn on its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Vec<(Style, String)>),
    /// A list's item, with its bullet or number.
    Item(String, Vec<(Style, String)>),
    Code(String),
}

const FENCE: &str = "```";

/// Splits Markdown into paragraphs, list items and code. Any other formatting stays as it's written.
pub fn blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    // The lines of a paragraph or item so far, and the item's marker.
    let mut open: Option<(Option<String>, String)> = None;
    let close = |open: &mut Option<(Option<String>, String)>, blocks: &mut Vec<Block>| {
        blocks.extend(open.take().map(|(marker, text)| match marker {
            Some(marker) => Block::Item(marker, spans(&text)),
            None => Block::Paragraph(spans(&text)),
        }));
    };
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.starts_with(FENCE) {
            close(&mut open, &mut blocks);
            let code: Vec<&str> = (lines.by_ref())
                .take_while(|line| !line.trim().starts_with(FENCE))
                .collect();
            blocks.push(Block::Code(code.join("\n")));
        } else if trimmed.is_empty() {
            close(&mut open, &mut blocks);
        } else if let Some((marker, rest)) = item(trimmed) {
            close(&mut open, &mut blocks);
            open = Some((Some(marker), rest.into()));
        } else if let Some((_, text)) = &mut open {
            text.push('\n');
            text.push_str(trimmed);
        } else {
            open = Some((None, trimmed.into()));
        }
    }
    close(&mut open, &mut blocks);
    blocks
}

/// A list item's marker, as it's shown, and its text.
fn item(line: &str) -> Option<(String, &str)> {
    let (marker, rest) = line.split_once(' ')?;
    if ["-", "*", "+"].contains(&marker) {
        return Some(("•".into(), rest));
    }
    let number = marker.strip_suffix('.')?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| (marker.into(), rest))
}

fn spans(mut text: &str) -> Vec<(Style, String)> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    while let Some(at) = text.find(['`', '*']) {
        let (before, rest) = text.split_at(at);
        plain.push_str(before);
        let (mark, style) = match rest.starts_with('`') {
            true => ("`", Style::Code),
            false => ("**", Style::Bold),
        };
        let marked = (rest.strip_prefix(mark))
            .and_then(|rest| rest.split_once(mark))
            .filter(|(inside, _)| !inside.is_empty());
        if let Some((inside, after)) = marked {
            if !plain.is_empty() {
                spans.push((Style::Plain, std::mem::take(&mut plain)));
            }
            spans.push((style, inside.into()));
            text = after;
        } else {
            plain.push_str(&rest[..1]);
            text = &rest[1..];
        }
    }
    plain.push_str(text);
    if !plain.is_empty() {
        spans.push((Style::Plain, plain));
    }
    spans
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

    fn plain(text: &str) -> Vec<(Style, String)> {
        vec![(Style::Plain, text.into())]
    }

    #[test]
    fn splits_paragraphs_lists_and_code() {
        let text = "One\ntwo.\n\n- a\n- b\n1. c\n\n```rust\nlet x;\n\n- y\n```\nEnd";
        let bullet = |text| Block::Item("•".into(), plain(text));
        assert_eq!(
            blocks(text),
            [
                Block::Paragraph(plain("One\ntwo.")),
                bullet("a"),
                bullet("b"),
                Block::Item("1.".into(), plain("c")),
                Block::Code("let x;\n\n- y".into()),
                Block::Paragraph(plain("End")),
            ]
        );
        // As it is while the rest is still being written.
        assert_eq!(blocks("```\nlet"), [Block::Code("let".into())]);
    }

    #[test]
    fn marks_bold_and_code_and_leaves_the_rest() {
        let bold = (Style::Bold, "b".to_string());
        let code = (Style::Code, "**c**".to_string());
        let space = || (Style::Plain, " ".to_string());
        assert_eq!(spans("**b** `**c**`"), [bold, space(), code]);
        for text in ["2 * 3 * 4", "an `open", "**open", "# é*"] {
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
