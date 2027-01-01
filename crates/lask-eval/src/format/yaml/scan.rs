//! The tokens of a YAML 1.1 text, as libyaml finds them: what it accepts
//! and refuses is what programs have been written against.

use std::collections::VecDeque;

/// A position, counted from 0 as the messages of libyaml do.
#[derive(Clone, Copy, Debug, Default)]
pub struct Mark {
    index: usize,
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Debug)]
pub struct Error {
    pub context: &'static str,
    pub problem: &'static str,
    pub at: Mark,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Plain,
    SingleQuoted,
    DoubleQuoted,
    Literal,
    Folded,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    StreamEnd,
    Version(u32, u32),
    /// `%TAG handle prefix`.
    TagDirective(String, String),
    DocumentStart,
    DocumentEnd,
    BlockSequenceStart,
    BlockMappingStart,
    BlockEnd,
    FlowSequenceStart,
    FlowSequenceEnd,
    FlowMappingStart,
    FlowMappingEnd,
    BlockEntry,
    FlowEntry,
    Key,
    Value,
    Alias(String),
    Anchor(String),
    /// A handle, empty for a tag given whole, and what follows it.
    Tag(String, String),
    Scalar(String, Style),
}

/// Where a key without a `?` may have begun.
#[derive(Clone, Copy, Default)]
struct SimpleKey {
    possible: bool,
    /// Whether nothing else can begin there.
    required: bool,
    /// The number, in the stream, of its first token.
    token: usize,
    at: Mark,
}

/// A simple key is on one line and no longer than this.
const SIMPLE_KEY: usize = 1024;

pub struct Scanner {
    text: Vec<char>,
    at: Mark,
    tokens: VecDeque<(Token, Mark)>,
    /// How many tokens were taken.
    taken: usize,
    ended: bool,
    /// The column of the block that is open, or -1, and those around it.
    indent: isize,
    indents: Vec<isize>,
    /// One for the block context, and one for each flow collection open.
    simple_keys: Vec<SimpleKey>,
    simple_key_allowed: bool,
}

type Scanned<T = ()> = Result<T, Error>;

impl Scanner {
    pub fn new(text: &str) -> Scanned<Scanner> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let refused = |c: &char| !matches!(c, '\t' | '\n' | '\r' | ' '..='~' | '\u{85}' | '\u{a0}'..='\u{fffd}' | '\u{10000}'..);
        if text.chars().any(|c| refused(&c)) {
            return Err(Error {
                context: "",
                problem: "control characters are not allowed",
                at: Mark::default(),
            });
        }
        Ok(Scanner {
            text: text.chars().collect(),
            at: Mark::default(),
            tokens: VecDeque::new(),
            taken: 0,
            ended: false,
            indent: -1,
            indents: Vec::new(),
            simple_keys: vec![SimpleKey::default()],
            simple_key_allowed: true,
        })
    }

    /// The next token, and where it begins.
    pub fn peek(&mut self) -> Scanned<(&Token, Mark)> {
        while !self.ended && self.needs_more()? {
            self.fetch()?;
        }
        match self.tokens.front() {
            Some((token, at)) => Ok((token, *at)),
            None => Ok((&Token::StreamEnd, self.at)),
        }
    }

    pub fn take(&mut self) -> Scanned<(Token, Mark)> {
        self.peek()?;
        self.taken += 1;
        Ok(self
            .tokens
            .pop_front()
            .unwrap_or((Token::StreamEnd, self.at)))
    }

    /// Whether the first token is not settled: there is none, or a `:`
    /// further on may make it a key.
    fn needs_more(&mut self) -> Scanned<bool> {
        if self.tokens.is_empty() {
            return Ok(true);
        }
        self.drop_stale_keys()?;
        let first = self.taken;
        Ok(self
            .simple_keys
            .iter()
            .any(|k| k.possible && k.token == first))
    }

    // Reading the text. Past its end every character is `\0`, which the
    // text itself has none of.

    fn char_at(&self, offset: usize) -> char {
        self.text
            .get(self.at.index + offset)
            .copied()
            .unwrap_or('\0')
    }

    fn is(&self, c: char) -> bool {
        self.char_at(0) == c
    }

    fn is_blank(&self) -> bool {
        is_blank(self.char_at(0))
    }

    fn is_break(&self) -> bool {
        is_break(self.char_at(0))
    }

    /// Whether the line ends here.
    fn is_line_end(&self) -> bool {
        self.is_break() || self.is('\0')
    }

    fn skip(&mut self) {
        self.at.index += 1;
        self.at.column += 1;
    }

    fn read(&mut self, into: &mut String) {
        into.push(self.char_at(0));
        self.skip();
    }

    /// Read a line break, all but the two of Unicode as `\n`.
    fn read_break(&mut self, into: &mut String) {
        let c = self.char_at(0);
        into.push(match c {
            '\u{2028}' | '\u{2029}' => c,
            _ => '\n',
        });
        self.at.index += if c == '\r' && self.char_at(1) == '\n' {
            2
        } else {
            1
        };
        self.at.column = 0;
        self.at.line += 1;
    }

    fn skip_break(&mut self) {
        if self.is_break() {
            self.read_break(&mut String::new());
        }
    }

    fn skip_blanks(&mut self) {
        while self.is_blank() {
            self.skip();
        }
    }

    fn skip_comment(&mut self) {
        if self.is('#') {
            while !self.is_line_end() {
                self.skip();
            }
        }
    }

    /// Whether `---` or `...` is here, alone at the start of a line.
    fn is_document_indicator(&self) -> bool {
        let same = |c| (0..3).all(|i| self.char_at(i) == c);
        self.at.column == 0 && (same('-') || same('.')) && is_blankz(self.char_at(3))
    }

    fn error<T>(&self, context: &'static str, problem: &'static str) -> Scanned<T> {
        Err(Error {
            context,
            problem,
            at: self.at,
        })
    }

    // Keys and blocks.

    fn in_flow(&self) -> bool {
        self.simple_keys.len() > 1
    }

    /// A simple key that the text went past can be none any more.
    fn drop_stale_keys(&mut self) -> Scanned {
        let at = self.at;
        for key in &mut self.simple_keys {
            let is_stale = key.at.line < at.line || key.at.index + SIMPLE_KEY < at.index;
            if key.possible && is_stale {
                if key.required {
                    return Err(no_colon(at));
                }
                key.possible = false;
            }
        }
        Ok(())
    }

    fn save_simple_key(&mut self) -> Scanned {
        if !self.simple_key_allowed {
            return Ok(());
        }
        let key = SimpleKey {
            possible: true,
            required: !self.in_flow() && self.indent == self.at.column as isize,
            token: self.taken + self.tokens.len(),
            at: self.at,
        };
        self.remove_simple_key()?;
        if let Some(last) = self.simple_keys.last_mut() {
            *last = key;
        }
        Ok(())
    }

    fn remove_simple_key(&mut self) -> Scanned {
        let at = self.at;
        if let Some(key) = self.simple_keys.last_mut() {
            if key.possible && key.required {
                return Err(no_colon(at));
            }
            key.possible = false;
        }
        Ok(())
    }

    /// Open a block at a column deeper than the one that is open. Its
    /// start goes before the token of that number, or after all.
    fn open_block(&mut self, start: Token, at: Mark, before: Option<usize>) {
        let column = at.column as isize;
        if self.in_flow() || self.indent >= column {
            return;
        }
        self.indents.push(self.indent);
        self.indent = column;
        let place = before.map_or(self.tokens.len(), |n| n - self.taken);
        self.tokens.insert(place, (start, at));
    }

    /// Close the blocks deeper than a column.
    fn close_blocks(&mut self, column: isize) {
        while !self.in_flow() && self.indent > column {
            self.tokens.push_back((Token::BlockEnd, self.at));
            self.indent = self.indents.pop().unwrap_or(-1);
        }
    }

    // One token.

    fn fetch(&mut self) -> Scanned {
        self.skip_to_token();
        self.drop_stale_keys()?;
        self.close_blocks(self.at.column as isize);
        let first = self.char_at(0);
        let second = self.char_at(1);
        if first == '\0' {
            if self.at.column != 0 {
                self.at.column = 0;
                self.at.line += 1;
            }
            self.close_blocks(-1);
            self.remove_simple_key()?;
            self.ended = true;
            self.tokens.push_back((Token::StreamEnd, self.at));
            return Ok(());
        }
        if self.at.column == 0 && first == '%' {
            self.close_blocks(-1);
            self.remove_simple_key()?;
            self.simple_key_allowed = false;
            let at = self.at;
            let directive = self.directive()?;
            self.tokens.push_back((directive, at));
            return Ok(());
        }
        if self.is_document_indicator() {
            self.close_blocks(-1);
            self.remove_simple_key()?;
            self.simple_key_allowed = false;
            let token = match first {
                '-' => Token::DocumentStart,
                _ => Token::DocumentEnd,
            };
            self.tokens.push_back((token, self.at));
            (0..3).for_each(|_| self.skip());
            return Ok(());
        }
        let in_flow = self.in_flow();
        match first {
            '[' | '{' => {
                self.save_simple_key()?;
                self.simple_keys.push(SimpleKey::default());
                self.simple_key_allowed = true;
                self.indicator(match first {
                    '[' => Token::FlowSequenceStart,
                    _ => Token::FlowMappingStart,
                });
                Ok(())
            }
            ']' | '}' => {
                self.remove_simple_key()?;
                if in_flow {
                    self.simple_keys.pop();
                }
                self.simple_key_allowed = false;
                self.indicator(match first {
                    ']' => Token::FlowSequenceEnd,
                    _ => Token::FlowMappingEnd,
                });
                Ok(())
            }
            ',' => {
                self.remove_simple_key()?;
                self.simple_key_allowed = true;
                self.indicator(Token::FlowEntry);
                Ok(())
            }
            '-' if is_blankz(second) => {
                if !in_flow {
                    if !self.simple_key_allowed {
                        let problem = "block sequence entries are not allowed in this context";
                        return self.error("", problem);
                    }
                    self.open_block(Token::BlockSequenceStart, self.at, None);
                }
                self.remove_simple_key()?;
                self.simple_key_allowed = true;
                self.indicator(Token::BlockEntry);
                Ok(())
            }
            '?' if in_flow || is_blankz(second) => {
                if !in_flow {
                    if !self.simple_key_allowed {
                        return self.error("", "mapping keys are not allowed in this context");
                    }
                    self.open_block(Token::BlockMappingStart, self.at, None);
                }
                self.remove_simple_key()?;
                self.simple_key_allowed = !in_flow;
                self.indicator(Token::Key);
                Ok(())
            }
            ':' if in_flow || is_blankz(second) => self.fetch_value(),
            '*' | '&' => {
                self.save_simple_key()?;
                self.simple_key_allowed = false;
                let at = self.at;
                let token = self.anchor()?;
                self.tokens.push_back((token, at));
                Ok(())
            }
            '!' => {
                self.save_simple_key()?;
                self.simple_key_allowed = false;
                let at = self.at;
                let token = self.tag()?;
                self.tokens.push_back((token, at));
                Ok(())
            }
            '|' | '>' if !in_flow => {
                self.remove_simple_key()?;
                self.simple_key_allowed = true;
                let at = self.at;
                let token = self.block_scalar(first == '|')?;
                self.tokens.push_back((token, at));
                Ok(())
            }
            '\'' | '"' => {
                self.save_simple_key()?;
                self.simple_key_allowed = false;
                let at = self.at;
                let token = self.quoted_scalar(first == '\'')?;
                self.tokens.push_back((token, at));
                Ok(())
            }
            _ if (!is_blankz(first) && !"-?:,[]{}#&*!|>'\"%@`".contains(first))
                || (first == '-' && !is_blank(second))
                || (!in_flow && "?:".contains(first) && !is_blankz(second)) =>
            {
                self.save_simple_key()?;
                self.simple_key_allowed = false;
                let at = self.at;
                let token = self.plain_scalar()?;
                self.tokens.push_back((token, at));
                Ok(())
            }
            _ => self.error(
                "while scanning for the next token",
                "found character that cannot start any token",
            ),
        }
    }

    fn indicator(&mut self, token: Token) {
        self.tokens.push_back((token, self.at));
        self.skip();
    }

    fn fetch_value(&mut self) -> Scanned {
        let in_flow = self.in_flow();
        let key = self.simple_keys.last().copied().unwrap_or_default();
        if key.possible {
            self.tokens
                .insert(key.token - self.taken, (Token::Key, key.at));
            self.open_block(Token::BlockMappingStart, key.at, Some(key.token));
            if let Some(last) = self.simple_keys.last_mut() {
                last.possible = false;
            }
            self.simple_key_allowed = false;
        } else {
            if !in_flow {
                if !self.simple_key_allowed {
                    return self.error("", "mapping values are not allowed in this context");
                }
                self.open_block(Token::BlockMappingStart, self.at, None);
            }
            self.simple_key_allowed = !in_flow;
        }
        self.indicator(Token::Value);
        Ok(())
    }

    fn skip_to_token(&mut self) {
        loop {
            if self.at.column == 0 && self.is('\u{feff}') {
                self.skip();
            }
            // A tab where a key may begin would be indentation.
            while self.is(' ') || ((self.in_flow() || !self.simple_key_allowed) && self.is('\t')) {
                self.skip();
            }
            self.skip_comment();
            if !self.is_break() {
                return;
            }
            self.skip_break();
            if !self.in_flow() {
                self.simple_key_allowed = true;
            }
        }
    }

    fn directive(&mut self) -> Scanned<Token> {
        const CONTEXT: &str = "while scanning a directive";
        self.skip();
        let name = self.word();
        if name.is_empty() {
            return self.error(CONTEXT, "could not find expected directive name");
        }
        if !is_blankz(self.char_at(0)) {
            return self.error(CONTEXT, "found unexpected non-alphabetical character");
        }
        self.skip_blanks();
        let token = match name.as_str() {
            "YAML" => {
                let major = self.version_number()?;
                if !self.is('.') {
                    return self.error(
                        "while scanning a %YAML directive",
                        "did not find expected digit or '.' character",
                    );
                }
                self.skip();
                Token::Version(major, self.version_number()?)
            }
            "TAG" => {
                const CONTEXT: &str = "while scanning a %TAG directive";
                let handle = self.tag_handle(true)?;
                if !self.is_blank() {
                    return self.error(CONTEXT, "did not find expected whitespace");
                }
                self.skip_blanks();
                let prefix = self.tag_uri(true, String::new())?;
                if !is_blankz(self.char_at(0)) {
                    let problem = "did not find expected whitespace or line break";
                    return self.error(CONTEXT, problem);
                }
                Token::TagDirective(handle, prefix)
            }
            _ => return self.error(CONTEXT, "found unknown directive name"),
        };
        self.end_line(CONTEXT)?;
        Ok(token)
    }

    /// The rest of a line that may only have a comment.
    fn end_line(&mut self, context: &'static str) -> Scanned {
        self.skip_blanks();
        self.skip_comment();
        if !self.is_line_end() {
            return self.error(context, "did not find expected comment or line break");
        }
        self.skip_break();
        Ok(())
    }

    fn version_number(&mut self) -> Scanned<u32> {
        const CONTEXT: &str = "while scanning a %YAML directive";
        let mut value = None;
        let mut length = 0;
        while let Some(digit) = self.char_at(0).to_digit(10) {
            length += 1;
            if length > 9 {
                return self.error(CONTEXT, "found extremely long version number");
            }
            value = Some(value.unwrap_or(0) * 10 + digit);
            self.skip();
        }
        match value {
            Some(value) => Ok(value),
            None => self.error(CONTEXT, "did not find expected version number"),
        }
    }

    fn word(&mut self) -> String {
        let mut word = String::new();
        while is_word(self.char_at(0)) {
            self.read(&mut word);
        }
        word
    }

    fn anchor(&mut self) -> Scanned<Token> {
        let is_anchor = self.is('&');
        self.skip();
        let name = self.word();
        let next = self.char_at(0);
        if name.is_empty() || !(is_blankz(next) || "?:,]}%@`".contains(next)) {
            let context = if is_anchor {
                "while scanning an anchor"
            } else {
                "while scanning an alias"
            };
            let problem = "did not find expected alphabetic or numeric character";
            return self.error(context, problem);
        }
        Ok(if is_anchor {
            Token::Anchor(name)
        } else {
            Token::Alias(name)
        })
    }

    fn tag(&mut self) -> Scanned<Token> {
        const CONTEXT: &str = "while scanning a tag";
        let token = if self.char_at(1) == '<' {
            self.skip();
            self.skip();
            let uri = self.tag_uri(true, String::new())?;
            if !self.is('>') {
                return self.error(CONTEXT, "did not find the expected '>'");
            }
            self.skip();
            Token::Tag(String::new(), uri)
        } else {
            let handle = self.tag_handle(false)?;
            if handle.len() > 1 && handle.ends_with('!') {
                let suffix = self.tag_uri(false, String::new())?;
                Token::Tag(handle, suffix)
            } else {
                // What was read as a handle is the start of the suffix.
                let suffix = self.tag_uri(false, handle)?;
                if suffix.is_empty() {
                    Token::Tag(String::new(), "!".into())
                } else {
                    Token::Tag("!".into(), suffix)
                }
            }
        };
        if !is_blankz(self.char_at(0)) && !(self.in_flow() && self.is(',')) {
            return self.error(CONTEXT, "did not find expected whitespace or line break");
        }
        Ok(token)
    }

    fn tag_handle(&mut self, in_directive: bool) -> Scanned<String> {
        let context = if in_directive {
            "while scanning a tag directive"
        } else {
            "while scanning a tag"
        };
        if !self.is('!') {
            return self.error(context, "did not find expected '!'");
        }
        self.skip();
        let mut handle = format!("!{}", self.word());
        if self.is('!') {
            self.read(&mut handle);
        } else if in_directive && handle != "!" {
            return self.error(context, "did not find expected '!'");
        }
        Ok(handle)
    }

    /// The URI of a tag, after the `!...` that was already read of it.
    fn tag_uri(&mut self, is_whole: bool, head: String) -> Scanned<String> {
        const CONTEXT: &str = "while parsing a tag";
        let had_any = !head.is_empty();
        let mut bytes = head.into_bytes();
        if had_any {
            bytes.remove(0);
        }
        let start = self.at.index;
        loop {
            let c = self.char_at(0);
            if !(is_word(c) || ";/?:@&=+$.%!~*'()".contains(c) || (is_whole && ",[]".contains(c))) {
                break;
            }
            if c != '%' {
                bytes.push(c as u8);
                self.skip();
                continue;
            }
            let (Some(high), Some(low)) =
                (self.char_at(1).to_digit(16), self.char_at(2).to_digit(16))
            else {
                return self.error(CONTEXT, "did not find URI escaped octet");
            };
            bytes.push((high * 16 + low) as u8);
            (0..3).for_each(|_| self.skip());
        }
        if !had_any && self.at.index == start {
            return self.error(CONTEXT, "did not find expected tag URI");
        }
        match String::from_utf8(bytes) {
            Ok(uri) => Ok(uri),
            Err(_) => self.error(CONTEXT, "found an incorrect UTF-8 octet"),
        }
    }

    fn block_scalar(&mut self, is_literal: bool) -> Scanned<Token> {
        const CONTEXT: &str = "while scanning a block scalar";
        self.skip();
        let mut chomping = None;
        let mut increment = None;
        for _ in 0..2 {
            let c = self.char_at(0);
            match c {
                '+' | '-' if chomping.is_none() => chomping = Some(c),
                '0' if increment.is_none() => {
                    return self.error(CONTEXT, "found an indentation indicator equal to 0");
                }
                '1'..='9' if increment.is_none() => increment = c.to_digit(10),
                _ => break,
            }
            self.skip();
        }
        self.end_line(CONTEXT)?;
        let mut indent = increment.map(|n| self.indent.max(0) as usize + n as usize);
        let mut text = String::new();
        let mut leading_break = String::new();
        let mut trailing_breaks = String::new();
        let mut leading_blank = false;
        self.block_scalar_breaks(&mut indent, &mut trailing_breaks)?;
        while Some(self.at.column) == indent && !self.is('\0') {
            // Lines are folded, but not at one that begins with a blank.
            let trailing_blank = self.is_blank();
            if !is_literal && leading_break == "\n" && !leading_blank && !trailing_blank {
                if trailing_breaks.is_empty() {
                    text.push(' ');
                }
                leading_break.clear();
            } else {
                text.push_str(&std::mem::take(&mut leading_break));
            }
            text.push_str(&std::mem::take(&mut trailing_breaks));
            leading_blank = trailing_blank;
            while !self.is_line_end() {
                self.read(&mut text);
            }
            if self.is_break() {
                self.read_break(&mut leading_break);
            }
            self.block_scalar_breaks(&mut indent, &mut trailing_breaks)?;
        }
        if chomping != Some('-') {
            text.push_str(&leading_break);
        }
        if chomping == Some('+') {
            text.push_str(&trailing_breaks);
        }
        let style = if is_literal {
            Style::Literal
        } else {
            Style::Folded
        };
        Ok(Token::Scalar(text, style))
    }

    /// Skip the indentation and empty lines before a line of a block
    /// scalar, and find out the indentation by the first when it was not
    /// given.
    fn block_scalar_breaks(&mut self, indent: &mut Option<usize>, breaks: &mut String) -> Scanned {
        let mut deepest = 0;
        loop {
            let is_indentation = |scanner: &Scanner| indent.is_none_or(|n| scanner.at.column < n);
            while is_indentation(self) && self.is(' ') {
                self.skip();
            }
            deepest = deepest.max(self.at.column);
            if is_indentation(self) && self.is('\t') {
                return self.error(
                    "while scanning a block scalar",
                    "found a tab character where an indentation space is expected",
                );
            }
            if !self.is_break() {
                break;
            }
            self.read_break(breaks);
        }
        if indent.is_none() {
            *indent = Some(deepest.max((self.indent + 1) as usize).max(1));
        }
        Ok(())
    }

    fn quoted_scalar(&mut self, is_single: bool) -> Scanned<Token> {
        const CONTEXT: &str = "while scanning a quoted scalar";
        let quote = if is_single { '\'' } else { '"' };
        let mut text = String::new();
        let mut space = Space::default();
        self.skip();
        loop {
            if self.is_document_indicator() {
                return self.error(CONTEXT, "found unexpected document indicator");
            }
            if self.is('\0') {
                return self.error(CONTEXT, "found unexpected end of stream");
            }
            space.has_break = false;
            while !is_blankz(self.char_at(0)) {
                if is_single && self.is(quote) && self.char_at(1) == quote {
                    text.push(quote);
                    self.skip();
                    self.skip();
                } else if self.is(quote) {
                    break;
                } else if !is_single && self.is('\\') && is_break(self.char_at(1)) {
                    self.skip();
                    self.skip_break();
                    space.has_break = true;
                    break;
                } else if !is_single && self.is('\\') {
                    text.push(self.escape()?);
                } else {
                    self.read(&mut text);
                }
            }
            if self.is(quote) {
                break;
            }
            self.scan_space(&mut space, None)?;
            space.fold_into(&mut text);
        }
        self.skip();
        let style = if is_single {
            Style::SingleQuoted
        } else {
            Style::DoubleQuoted
        };
        Ok(Token::Scalar(text, style))
    }

    fn escape(&mut self) -> Scanned<char> {
        const CONTEXT: &str = "while parsing a quoted scalar";
        let code_length = match self.char_at(1) {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            c => {
                let c = match c {
                    '0' => '\0',
                    'a' => '\x07',
                    'b' => '\x08',
                    't' | '\t' => '\t',
                    'n' => '\n',
                    'v' => '\x0b',
                    'f' => '\x0c',
                    'r' => '\r',
                    'e' => '\x1b',
                    ' ' | '"' | '/' | '\\' => c,
                    'N' => '\u{85}',
                    '_' => '\u{a0}',
                    'L' => '\u{2028}',
                    'P' => '\u{2029}',
                    _ => return self.error(CONTEXT, "found unknown escape character"),
                };
                self.skip();
                self.skip();
                return Ok(c);
            }
        };
        self.skip();
        self.skip();
        let mut code: u32 = 0;
        for i in 0..code_length {
            let Some(digit) = self.char_at(i).to_digit(16) else {
                return self.error(CONTEXT, "did not find expected hexdecimal number");
            };
            code = (code << 4) + digit;
        }
        let Some(c) = char::from_u32(code) else {
            return self.error(CONTEXT, "found invalid Unicode character escape code");
        };
        (0..code_length).for_each(|_| self.skip());
        Ok(c)
    }

    fn plain_scalar(&mut self) -> Scanned<Token> {
        const CONTEXT: &str = "while scanning a plain scalar";
        let in_flow = self.in_flow();
        let indent = self.indent + 1;
        let mut text = String::new();
        let mut space = Space::default();
        loop {
            if self.is_document_indicator() || self.is('#') {
                break;
            }
            while !is_blankz(self.char_at(0)) {
                let c = self.char_at(0);
                let next = self.char_at(1);
                if in_flow && c == ':' && ",?[]{}".contains(next) {
                    return self.error(CONTEXT, "found unexpected ':'");
                }
                if (c == ':' && is_blankz(next)) || (in_flow && ",[]{}".contains(c)) {
                    break;
                }
                space.fold_into(&mut text);
                space.has_break = false;
                self.read(&mut text);
            }
            if !(self.is_blank() || self.is_break()) {
                break;
            }
            self.scan_space(&mut space, Some(indent))?;
            if !in_flow && (self.at.column as isize) < indent {
                break;
            }
        }
        if space.has_break {
            self.simple_key_allowed = true;
        }
        Ok(Token::Scalar(text, Style::Plain))
    }

    /// Read the white space inside a scalar. Of a plain one, a tab may
    /// not stand for indentation.
    fn scan_space(&mut self, space: &mut Space, indent: Option<isize>) -> Scanned {
        while self.is_blank() || self.is_break() {
            if self.is_break() {
                let is_first = !space.has_break;
                space.has_break = true;
                space.blanks.clear();
                self.read_break(if is_first {
                    &mut space.leading_break
                } else {
                    &mut space.trailing_breaks
                });
            } else if space.has_break {
                if self.is('\t') && indent.is_some_and(|n| (self.at.column as isize) < n) {
                    return self.error(
                        "while scanning a plain scalar",
                        "found a tab character that violates indentation",
                    );
                }
                self.skip();
            } else {
                self.read(&mut space.blanks);
            }
        }
        Ok(())
    }
}

/// White space inside a scalar of more than one line.
#[derive(Default)]
struct Space {
    has_break: bool,
    /// The blanks, when there is no line break.
    blanks: String,
    leading_break: String,
    trailing_breaks: String,
}

impl Space {
    /// Write what it stands for: one line break is a space, and of more
    /// the first is dropped.
    fn fold_into(&mut self, text: &mut String) {
        if self.has_break {
            if self.leading_break != "\n" {
                text.push_str(&self.leading_break);
            } else if self.trailing_breaks.is_empty() {
                text.push(' ');
            }
            text.push_str(&self.trailing_breaks);
        } else {
            text.push_str(&self.blanks);
        }
        self.blanks.clear();
        self.leading_break.clear();
        self.trailing_breaks.clear();
    }
}

fn no_colon(at: Mark) -> Error {
    Error {
        context: "while scanning a simple key",
        problem: "could not find expected ':'",
        at,
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

pub fn is_break(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn is_blankz(c: char) -> bool {
    is_blank(c) || is_break(c) || c == '\0'
}
