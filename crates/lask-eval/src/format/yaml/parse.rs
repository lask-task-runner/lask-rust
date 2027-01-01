//! The tree of a YAML 1.1 text, by the grammar of libyaml.

use super::scan::{Error, Mark, Scanner, Style, Token};

/// A node as it is written. What an alias names, and which value a scalar
/// is of, is for the reader of the tree.
pub enum Node {
    Alias(String),
    Scalar(Properties, String, Style),
    Sequence(Properties, Vec<Node>),
    Mapping(Properties, Vec<(Node, Node)>),
}

#[derive(Default)]
pub struct Properties {
    pub anchor: Option<String>,
    /// The whole URI of the tag.
    pub tag: Option<String>,
}

type Parsed<T> = Result<T, Error>;

/// The documents of a text.
pub fn parse(text: &str) -> Parsed<Vec<Node>> {
    let mut parser = Parser {
        scanner: Scanner::new(text)?,
        tags: Vec::new(),
    };
    let mut documents = Vec::new();
    loop {
        if !documents.is_empty() {
            while parser.next_is(&Token::DocumentEnd)? {
                parser.skip()?;
            }
        }
        if parser.next_is(&Token::StreamEnd)? {
            return Ok(documents);
        }
        documents.push(parser.document(documents.is_empty())?);
    }
}

struct Parser {
    scanner: Scanner,
    /// The prefixes that the handles of tags stand for.
    tags: Vec<(String, String)>,
}

impl Parser {
    fn peek(&mut self) -> Parsed<&Token> {
        Ok(self.scanner.peek()?.0)
    }

    fn next_is(&mut self, token: &Token) -> Parsed<bool> {
        Ok(self.peek()? == token)
    }

    fn skip(&mut self) -> Parsed<()> {
        self.scanner.take().map(|_| ())
    }

    /// Take the next token when it is this one.
    fn accept(&mut self, token: &Token) -> Parsed<bool> {
        let is_next = self.next_is(token)?;
        if is_next {
            self.skip()?;
        }
        Ok(is_next)
    }

    fn error<T>(&mut self, context: &'static str, problem: &'static str) -> Parsed<T> {
        let at: Mark = self.scanner.peek()?.1;
        Err(Error {
            context,
            problem,
            at,
        })
    }

    fn document(&mut self, is_first: bool) -> Parsed<Node> {
        let is_bare = is_first
            && !matches!(
                self.peek()?,
                Token::Version(..) | Token::TagDirective(..) | Token::DocumentStart
            );
        self.directives()?;
        let root = if is_bare {
            self.node(true, false)?
        } else {
            if !self.accept(&Token::DocumentStart)? {
                return self.error("", "did not find expected <document start>");
            }
            let is_empty = matches!(
                self.peek()?,
                Token::Version(..)
                    | Token::TagDirective(..)
                    | Token::DocumentStart
                    | Token::DocumentEnd
                    | Token::StreamEnd
            );
            if is_empty {
                empty()
            } else {
                self.node(true, false)?
            }
        };
        self.accept(&Token::DocumentEnd)?;
        Ok(root)
    }

    fn directives(&mut self) -> Parsed<()> {
        self.tags.clear();
        let mut has_version = false;
        loop {
            match self.peek()?.clone() {
                Token::Version(major, minor) => {
                    if has_version {
                        return self.error("", "found duplicate %YAML directive");
                    }
                    if major != 1 || !(1..=2).contains(&minor) {
                        return self.error("", "found incompatible YAML document");
                    }
                    has_version = true;
                }
                Token::TagDirective(handle, prefix) => {
                    if self.tags.iter().any(|(known, _)| *known == handle) {
                        return self.error("", "found duplicate %TAG directive");
                    }
                    self.tags.push((handle, prefix));
                }
                _ => break,
            }
            self.skip()?;
        }
        self.tags.push(("!".into(), "!".into()));
        self.tags.push(("!!".into(), "tag:yaml.org,2002:".into()));
        Ok(())
    }

    /// A node, in a block or inside a flow collection. As the value of a
    /// key, a sequence need not be indented.
    fn node(&mut self, in_block: bool, may_be_indentless: bool) -> Parsed<Node> {
        crate::deep(|| {
            if let Token::Alias(name) = self.peek()? {
                let name = name.clone();
                self.skip()?;
                return Ok(Node::Alias(name));
            }
            let properties = self.properties()?;
            match self.peek()?.clone() {
                Token::BlockEntry if may_be_indentless => {
                    Ok(Node::Sequence(properties, self.indentless_sequence()?))
                }
                Token::Scalar(text, style) => {
                    self.skip()?;
                    Ok(Node::Scalar(properties, text, style))
                }
                Token::FlowSequenceStart => Ok(Node::Sequence(properties, self.flow_sequence()?)),
                Token::FlowMappingStart => Ok(Node::Mapping(properties, self.flow_mapping()?)),
                Token::BlockSequenceStart if in_block => {
                    Ok(Node::Sequence(properties, self.block_sequence()?))
                }
                Token::BlockMappingStart if in_block => {
                    Ok(Node::Mapping(properties, self.block_mapping()?))
                }
                _ if properties.anchor.is_some() || properties.tag.is_some() => {
                    Ok(Node::Scalar(properties, String::new(), Style::Plain))
                }
                _ => {
                    let context = if in_block {
                        "while parsing a block node"
                    } else {
                        "while parsing a flow node"
                    };
                    self.error(context, "did not find expected node content")
                }
            }
        })
    }

    /// An anchor and a tag, in either order.
    fn properties(&mut self) -> Parsed<Properties> {
        let mut properties = Properties::default();
        loop {
            match self.peek()?.clone() {
                Token::Anchor(name) if properties.anchor.is_none() => {
                    properties.anchor = Some(name);
                }
                Token::Tag(handle, suffix) if properties.tag.is_none() => {
                    let prefix = match self.tags.iter().find(|(known, _)| *known == handle) {
                        _ if handle.is_empty() => "",
                        Some((_, prefix)) => prefix,
                        None => {
                            let problem = "found undefined tag handle";
                            return self.error("while parsing a node", problem);
                        }
                    };
                    properties.tag = Some(format!("{prefix}{suffix}"));
                }
                _ => return Ok(properties),
            }
            self.skip()?;
        }
    }

    fn block_sequence(&mut self) -> Parsed<Vec<Node>> {
        self.skip()?;
        let mut items = Vec::new();
        loop {
            if self.accept(&Token::BlockEnd)? {
                return Ok(items);
            }
            if !self.accept(&Token::BlockEntry)? {
                return self.error(
                    "while parsing a block collection",
                    "did not find expected '-' indicator",
                );
            }
            items.push(match self.peek()? {
                Token::BlockEntry | Token::BlockEnd => empty(),
                _ => self.node(true, false)?,
            });
        }
    }

    fn indentless_sequence(&mut self) -> Parsed<Vec<Node>> {
        let mut items = Vec::new();
        while self.accept(&Token::BlockEntry)? {
            items.push(match self.peek()? {
                Token::BlockEntry | Token::Key | Token::Value | Token::BlockEnd => empty(),
                _ => self.node(true, false)?,
            });
        }
        Ok(items)
    }

    fn block_mapping(&mut self) -> Parsed<Vec<(Node, Node)>> {
        self.skip()?;
        let mut entries = Vec::new();
        loop {
            if self.accept(&Token::BlockEnd)? {
                return Ok(entries);
            }
            if !self.accept(&Token::Key)? {
                return self.error("while parsing a block mapping", "did not find expected key");
            }
            let key = self.block_entry_part()?;
            let value = if self.accept(&Token::Value)? {
                self.block_entry_part()?
            } else {
                empty()
            };
            entries.push((key, value));
        }
    }

    fn block_entry_part(&mut self) -> Parsed<Node> {
        match self.peek()? {
            Token::Key | Token::Value | Token::BlockEnd => Ok(empty()),
            _ => self.node(true, true),
        }
    }

    fn flow_sequence(&mut self) -> Parsed<Vec<Node>> {
        self.skip()?;
        let mut items = Vec::new();
        loop {
            if self.accept(&Token::FlowSequenceEnd)? {
                return Ok(items);
            }
            if !items.is_empty() {
                if !self.accept(&Token::FlowEntry)? {
                    return self.error(
                        "while parsing a flow sequence",
                        "did not find expected ',' or ']'",
                    );
                }
                if self.accept(&Token::FlowSequenceEnd)? {
                    return Ok(items);
                }
            }
            items.push(if self.accept(&Token::Key)? {
                self.single_entry()?
            } else {
                self.node(false, false)?
            });
        }
    }

    /// `[key: value]` is a sequence of mappings of one entry.
    fn single_entry(&mut self) -> Parsed<Node> {
        let ends = |token: &Token| matches!(token, Token::FlowEntry | Token::FlowSequenceEnd);
        let next = self.peek()?;
        let key = if ends(next) || *next == Token::Value {
            self.skip()?;
            empty()
        } else {
            self.node(false, false)?
        };
        let value = if self.accept(&Token::Value)? && !ends(self.peek()?) {
            self.node(false, false)?
        } else {
            empty()
        };
        Ok(Node::Mapping(Properties::default(), vec![(key, value)]))
    }

    fn flow_mapping(&mut self) -> Parsed<Vec<(Node, Node)>> {
        self.skip()?;
        let ends = |token: &Token| matches!(token, Token::FlowEntry | Token::FlowMappingEnd);
        let mut entries = Vec::new();
        loop {
            if self.accept(&Token::FlowMappingEnd)? {
                return Ok(entries);
            }
            if !entries.is_empty() {
                if !self.accept(&Token::FlowEntry)? {
                    return self.error(
                        "while parsing a flow mapping",
                        "did not find expected ',' or '}'",
                    );
                }
                if self.accept(&Token::FlowMappingEnd)? {
                    return Ok(entries);
                }
            }
            if !self.accept(&Token::Key)? {
                // A key alone, of no value.
                entries.push((self.node(false, false)?, empty()));
                continue;
            }
            let next = self.peek()?;
            let key = if ends(next) || *next == Token::Value {
                empty()
            } else {
                self.node(false, false)?
            };
            let value = if self.accept(&Token::Value)? && !ends(self.peek()?) {
                self.node(false, false)?
            } else {
                empty()
            };
            entries.push((key, value));
        }
    }
}

fn empty() -> Node {
    Node::Scalar(Properties::default(), String::new(), Style::Plain)
}
