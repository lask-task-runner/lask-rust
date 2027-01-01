//! Documentation comments (spec 3.1): the block of comments directly
//! above a declaration, and the tags written in it (`@param`, `@return`,
//! `@example`, `@hidden`, `@complete`). Documentation has no effect on
//! what a program means.

use crate::span::Span;
use crate::text::kebab_to_snake;

/// A documentation comment. A declaration with no comment above it has
/// the default one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc {
    pub summary: Option<String>,
    pub description: Option<String>,
    /// Each parameter's name, in snake case (spec 11.2), and its
    /// documentation, in order of appearance.
    pub params: Vec<(String, String)>,
    pub returns: Option<String>,
    pub examples: Vec<String>,
    /// Each parameter's name, in snake case, and the words of its
    /// `@complete` tag, which say what shell completion offers for its
    /// value (spec 11.7).
    pub complete: Vec<(String, Vec<String>)>,
    pub hidden: bool,
}

/// The documentation of the declaration that starts on a line: the run
/// of comments that ends on the line above it and goes up without a gap,
/// without the comment markers. `comments` are the spans of the comments
/// of `src`, as `lex_with_comments` gives them.
pub fn block_above(src: &str, comments: &[Span], line: u32) -> Option<String> {
    let mut block = Vec::new();
    let mut above = line.checked_sub(1)?;
    while let Some(comment) = comments
        .iter()
        .find(|c| c.end().is_some_and(|e| e.line == above))
    {
        block.push(without_markers(&comment.text(src)));
        above = comment.start().map_or(0, |s| s.line) - 1;
    }
    block.reverse();
    (!block.is_empty()).then(|| block.join("\n"))
}

fn without_markers(comment: &str) -> String {
    let text = comment.strip_prefix("//").map_or(comment, str::trim_start);
    let text = match text.strip_prefix("/*") {
        Some(rest) => rest.strip_suffix("*/").unwrap_or(rest).trim(),
        None => text,
    };
    text.trim_end().to_string()
}

impl Doc {
    /// Splits the text of a documentation comment into its parts.
    ///
    /// The first paragraph is the summary, as one line because that is
    /// where it is shown. The paragraphs up to the first tag are the
    /// description. An unknown tag is no error: it is kept in the
    /// description as written.
    ///
    /// ```
    /// use lask_syntax::doc::Doc;
    /// let doc = Doc::parse("Build it.\n\n@param out-dir where");
    /// assert_eq!(doc.summary.as_deref(), Some("Build it."));
    /// assert_eq!(doc.params, [("out_dir".into(), "where".into())]);
    /// ```
    pub fn parse(text: &str) -> Doc {
        let lines: Vec<&str> = text.lines().collect();
        let body = lines.iter().take_while(|l| !is_tag(l)).count();
        let (body, mut tags) = lines.split_at(body);

        let blank = |l: &&str| l.trim().is_empty();
        let mut paragraphs = body.split(blank).filter(|p| !p.is_empty());
        let words = |p: &[&str]| p.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        let summary = paragraphs.next().map(words);
        let rest: Vec<String> = paragraphs.map(|p| p.join("\n")).collect();
        let mut doc = Doc {
            summary,
            description: non_empty(&rest.join("\n\n")),
            ..Doc::default()
        };
        // A line that is no tag goes on with the tag above it.
        while let Some((first, after)) = tags.split_first() {
            let more = after.iter().take_while(|l| !is_tag(l)).count();
            let tag = &first.trim_start()[1..];
            let name = tag.split([' ', '\t']).next().unwrap_or("");
            let mut payload = vec![&tag[name.len()..]];
            payload.extend(&after[..more]);
            doc.tag(name, payload.join("\n").trim_end());
            tags = &after[more..];
        }
        doc
    }

    fn tag(&mut self, name: &str, payload: &str) {
        match name {
            "param" => {
                let payload = payload.trim_start();
                let param = payload.split([' ', '\t']).next().unwrap_or("");
                if !param.is_empty() {
                    let text = payload[param.len()..].trim().to_string();
                    self.params.push((kebab_to_snake(param), text));
                }
            }
            // Never evaluated: the words are read as written.
            "complete" => {
                let mut words = payload.split_whitespace().map(String::from);
                let param = words.next();
                let words: Vec<String> = words.collect();
                if let Some(param) = param
                    && !words.is_empty()
                {
                    self.complete.push((kebab_to_snake(&param), words));
                }
            }
            "return" => self.returns = non_empty(payload),
            "example" => self.examples.extend(non_empty(payload)),
            "hidden" => self.hidden = true,
            _ => {
                let tag = format!("@{name}{payload}");
                self.description = match &self.description {
                    Some(text) => Some(format!("{text}\n\n{}", tag.trim_end())),
                    None => non_empty(&tag),
                };
            }
        }
    }
}

fn is_tag(line: &str) -> bool {
    line.trim_start().starts_with('@')
}

fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}
