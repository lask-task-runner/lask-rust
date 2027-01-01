//! The shell reading of a command string (spec 6.6, "Shell syntax"): the
//! POSIX structure the static checks of a command stand on, namely
//! whether the string is well formed, and the simple commands it runs
//! with their words (spec 5, command schemas).
//!
//! The reading follows the determinacy principle of 10.9. It stops at
//! the first construct whose reading depends on the shell dialect or on
//! a value (a reserved word in command position, a here-document, a hole
//! written `#!{e}`, and the others 6.6 lists), and nothing past that
//! point is reported. What it reports before it is an error in every
//! POSIX shell.
//!
//! It is a separate reading from the scan of `command_words`, which
//! dispatch keeps: that scan is specified as a lexical procedure of its
//! own, and takes reserved words and redirections for ordinary words.

use crate::ast::TextPart;
use crate::command_words::{chars_with_spans, is_assignment};
use crate::span::Span;

/// What a command string reads as, up to where reading stops.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShellReading {
    /// The first syntax error, with where it is and what is wrong.
    pub problem: Option<(Span, String)>,
    /// The simple commands with a command word, nested ones included, in
    /// source order.
    pub commands: Vec<SimpleCommand>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SimpleCommand {
    /// The command word, after any assignment words.
    pub name: ShellWord,
    /// The words after it, without redirections and their targets.
    pub args: Vec<ShellWord>,
    /// Reading stopped inside this command, so words may follow the last
    /// argument that were not read.
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShellWord {
    pub span: Span,
    /// The literal text the word begins with, quotes removed: all of it
    /// when `literal`.
    pub prefix: String,
    /// The word is literal text, its value `prefix`.
    pub literal: bool,
    /// Nothing in it is quoted, escaped or expanded.
    pub plain: bool,
    /// It expands to exactly one field. A hole does (6.6); an unquoted
    /// parameter expansion, substitution or pattern may not.
    pub single: bool,
}

/// Reads a command string, given as the parts of its expression.
pub fn read_shell(parts: &[TextPart]) -> ShellReading {
    let atoms = atoms(parts);
    let mut lexer = Lexer::new(&atoms, false);
    let end = lexer.run();
    let mut reading = match end {
        Err(End::Bad(span, why)) => return failed(span, why),
        Err(End::Unclosed(why)) => return failed(Span::NONE, why.into()),
        Err(End::Stop) => lexer.finish(true),
        Ok(_) => lexer.finish(false),
    };
    reading.commands.sort_by_key(|c| c.name.span.start());
    reading
}

fn failed(span: Span, why: String) -> ShellReading {
    ShellReading {
        problem: Some((span, why)),
        commands: Vec::new(),
    }
}

// Tokens --------------------------------------------------------------------

/// A character, or a hole. One written `#!{e}` is parsed by the shell,
/// so it can be anything (6.6).
#[derive(Clone, Debug)]
enum Atom {
    Char(Span, char),
    Hole(Span),
    RawHole,
}

impl Atom {
    fn char(&self) -> Option<char> {
        match self {
            Atom::Char(_, c) => Some(*c),
            _ => None,
        }
    }
}

fn atoms(parts: &[TextPart]) -> Vec<Atom> {
    let mut out = Vec::new();
    for part in parts {
        match part {
            TextPart::Chunk(span, text) => {
                let chars = chars_with_spans(span, text).into_iter();
                out.extend(chars.map(|(span, c)| Atom::Char(span, c)));
            }
            TextPart::Interp(e) => out.push(Atom::Hole(e.span.clone())),
            TextPart::Raw(_) => out.push(Atom::RawHole),
        }
    }
    out
}

#[derive(Debug)]
enum Token {
    Word(ShellWord),
    /// `&&`, `||`, `|`, `;`, `;;`, `&`, `(`, `)` or a newline.
    Op(Span, &'static str),
    /// A redirection, its target still to come.
    Redirect(Span, &'static str),
}

/// Why lexing ended early.
enum End {
    /// At a construct reading cannot see past.
    Stop,
    /// At a syntax error.
    Bad(Span, String),
    /// With the input, inside a region. Its opener knows where.
    Unclosed(&'static str),
}

fn bad<T>(span: &Span, why: impl Into<String>) -> Result<T, End> {
    Err(End::Bad(span.clone(), why.into()))
}

/// Lexes a script: a whole string, or the inside of a `$(`, up to its
/// closing `)`.
struct Lexer<'a> {
    atoms: &'a [Atom],
    at: usize,
    /// Whether the input is the inside of a `$(`.
    inner: bool,
    tokens: Vec<Token>,
    /// What the substitutions read so far read as.
    nested: Vec<ShellReading>,
    /// The word being built.
    word: Option<ShellWord>,
    /// Open `(`, which tells the `)` that closes a command substitution
    /// from one that closes a group.
    depth: usize,
}

impl<'a> Lexer<'a> {
    fn new(atoms: &'a [Atom], inner: bool) -> Lexer<'a> {
        Lexer {
            atoms,
            at: 0,
            inner,
            tokens: Vec::new(),
            nested: Vec::new(),
            word: None,
            depth: 0,
        }
    }

    fn next(&mut self) -> Option<&'a Atom> {
        let atom = self.atoms.get(self.at)?;
        self.at += 1;
        Some(atom)
    }

    /// The next character with its span, if a character is next.
    fn peek(&self) -> Option<(&'a Span, char)> {
        self.peek_after(0)
    }

    fn peek_after(&self, n: usize) -> Option<(&'a Span, char)> {
        match self.atoms.get(self.at + n) {
            Some(Atom::Char(span, c)) => Some((span, *c)),
            _ => None,
        }
    }

    /// Takes the next character if it is this one.
    fn take(&mut self, c: char) -> Option<&'a Span> {
        let (span, next) = self.peek()?;
        (next == c).then(|| {
            self.at += 1;
            span
        })
    }

    /// Reads to the end, or to the `)` of a command substitution, and
    /// gives how many atoms that took.
    fn run(&mut self) -> Result<usize, End> {
        while let Some(atom) = self.next() {
            let (span, c) = match atom {
                Atom::RawHole => return Err(End::Stop),
                Atom::Hole(span) => {
                    self.hole(span);
                    continue;
                }
                Atom::Char(span, c) => (span, *c),
            };
            match c {
                ' ' | '\t' => self.flush(),
                '\n' | '\r' => self.op(span.clone(), "\n"),
                '\\' => match self.next() {
                    Some(Atom::Char(at, escaped)) => {
                        self.extend(span).plain = false;
                        self.literal(at, *escaped);
                    }
                    Some(Atom::Hole(at)) => {
                        self.extend(span).plain = false;
                        self.hole(at);
                    }
                    Some(Atom::RawHole) => return Err(End::Stop),
                    None => self.literal(span, '\\'),
                },
                '\'' => self.single_quoted(span)?,
                '"' => self.double_quoted(span)?,
                '`' => self.backquoted(span, false)?,
                '$' => self.dollar(span, false)?,
                '#' if self.word.is_none() => self.comment()?,
                '|' => match self.peek() {
                    Some((_, '&')) => return Err(End::Stop),
                    Some((end, '>')) => return bad(&span.to(end), lask_operator("|>")),
                    _ => self.doubled(span, '|', "|", "||"),
                },
                '&' => self.doubled(span, '&', "&", "&&"),
                ';' => self.doubled(span, ';', ";", ";;"),
                '(' if self.word.is_some() => return Err(End::Stop),
                '(' => {
                    self.op(span.clone(), "(");
                    self.depth += 1;
                }
                ')' if self.inner && self.depth == 0 => {
                    self.flush();
                    return Ok(self.at);
                }
                ')' => {
                    self.op(span.clone(), ")");
                    self.depth = self.depth.saturating_sub(1);
                }
                '<' | '>' => self.redirect(span, c)?,
                '*' | '?' | '[' => {
                    let word = self.extend(span);
                    word.literal = false;
                    word.single = false;
                }
                '~' if self.word.is_none() => self.hole(span),
                _ => self.literal(span, c),
            }
        }
        if self.inner {
            return Err(End::Unclosed("unterminated command substitution"));
        }
        self.flush();
        Ok(self.at)
    }

    /// What the tokens read so far read as, with the substitutions among
    /// them. With `cut` the tokens end where reading stopped.
    fn finish(self, cut: bool) -> ShellReading {
        let mut reading = Parser::new(cut).run(self.tokens);
        let mut problems = Vec::from_iter(reading.problem);
        for nested in self.nested {
            problems.extend(nested.problem);
            reading.commands.extend(nested.commands);
        }
        problems.sort_by_key(|(span, _)| span.start());
        reading.problem = problems.into_iter().next();
        reading
    }

    // Words

    /// The word being built, started if none is, now reaching to the end
    /// of this span.
    fn extend(&mut self, span: &Span) -> &mut ShellWord {
        let word = self.word.get_or_insert_with(|| ShellWord {
            span: span.clone(),
            prefix: String::new(),
            literal: true,
            plain: true,
            single: true,
        });
        word.span = word.span.to(span);
        word
    }

    /// A literal character of the word.
    fn literal(&mut self, span: &Span, c: char) {
        let word = self.extend(span);
        if word.literal {
            word.prefix.push(c);
        }
    }

    /// An expansion that is one field.
    fn hole(&mut self, span: &Span) {
        let word = self.extend(span);
        word.literal = false;
        word.plain = false;
    }

    /// An expansion, which stays one field only when it is quoted.
    fn expansion(&mut self, span: &Span, quoted: bool) {
        self.hole(span);
        self.extend(span).single &= quoted;
    }

    fn flush(&mut self) {
        self.tokens.extend(self.word.take().map(Token::Word));
    }

    fn op(&mut self, span: Span, text: &'static str) {
        self.flush();
        self.tokens.push(Token::Op(span, text));
    }

    fn doubled(&mut self, span: &Span, c: char, one: &'static str, two: &'static str) {
        match self.take(c) {
            Some(end) => self.op(span.to(end), two),
            None => self.op(span.clone(), one),
        }
    }

    fn redirect(&mut self, span: &Span, c: char) -> Result<(), End> {
        // The digits right before a redirection are the descriptor it
        // redirects, not a word.
        let digits = |w: &ShellWord| {
            w.literal
                && w.plain
                && !w.prefix.is_empty()
                && w.prefix.chars().all(|c| c.is_ascii_digit())
        };
        if self.word.as_ref().is_some_and(digits) {
            self.word = None;
        } else {
            self.flush();
        }
        let next = self.peek();
        let text = match (c, next.map(|n| n.1)) {
            // A here-document.
            ('<', Some('<')) => return Err(End::Stop),
            ('<', Some('|')) => {
                let end = next.map_or(&Span::NONE, |n| n.0);
                return bad(&span.to(end), lask_operator("<|"));
            }
            ('<', Some('&')) => "<&",
            ('<', Some('>')) => "<>",
            ('>', Some('>')) => ">>",
            ('>', Some('&')) => ">&",
            ('>', Some('|')) => ">|",
            ('<', _) => "<",
            _ => ">",
        };
        let mut span = span.clone();
        if let (2, Some((end, _))) = (text.len(), next) {
            span = span.to(end);
            self.at += 1;
        }
        // Process substitution, which only some shells have.
        if matches!(self.peek(), Some((_, '('))) {
            return Err(End::Stop);
        }
        self.tokens.push(Token::Redirect(span, text));
        Ok(())
    }

    /// A comment runs to the end of the line. A hole in it may hold a
    /// newline, which would end it.
    fn comment(&mut self) -> Result<(), End> {
        while let Some(atom) = self.atoms.get(self.at) {
            match atom.char() {
                Some('\n' | '\r') => break,
                Some(_) => self.at += 1,
                None => return Err(End::Stop),
            }
        }
        Ok(())
    }

    fn single_quoted(&mut self, open: &Span) -> Result<(), End> {
        self.extend(open).plain = false;
        loop {
            match self.next() {
                Some(Atom::Char(_, '\'')) => return Ok(()),
                Some(Atom::Char(span, c)) => self.literal(span, *c),
                Some(Atom::Hole(span)) => self.hole(span),
                Some(Atom::RawHole) => return Err(End::Stop),
                None => return bad(open, "unterminated quoted region"),
            }
        }
    }

    fn double_quoted(&mut self, open: &Span) -> Result<(), End> {
        self.extend(open).plain = false;
        loop {
            match self.next() {
                Some(Atom::Char(_, '"')) => return Ok(()),
                Some(Atom::Char(_, '\\')) => match self.peek() {
                    Some((span, c @ ('$' | '`' | '"' | '\\' | '\n'))) => {
                        self.at += 1;
                        self.literal(span, c);
                    }
                    _ => self.literal(open, '\\'),
                },
                Some(Atom::Char(span, '$')) => self.dollar(span, true)?,
                Some(Atom::Char(span, '`')) => self.backquoted(span, true)?,
                Some(Atom::Char(span, c)) => self.literal(span, *c),
                Some(Atom::Hole(span)) => self.hole(span),
                Some(Atom::RawHole) => return Err(End::Stop),
                None => return bad(open, "unterminated quoted region"),
            }
        }
    }

    // Expansions

    /// What follows a `$`.
    fn dollar(&mut self, span: &Span, quoted: bool) -> Result<(), End> {
        let name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        match self.atoms.get(self.at) {
            Some(Atom::Char(_, '(')) if matches!(self.peek_after(1), Some((_, '('))) => {
                self.at += 2;
                self.expansion(span, true);
                self.arithmetic(span)
            }
            Some(Atom::Char(_, '(')) => {
                self.at += 1;
                self.substitution(span, quoted)
            }
            Some(Atom::Char(_, '{')) => {
                self.at += 1;
                self.expansion(span, quoted);
                self.braced(span)
            }
            Some(Atom::Char(_, '\'') | Atom::Hole(_) | Atom::RawHole) if !quoted => Err(End::Stop),
            Some(Atom::Char(_, c)) if c.is_ascii_digit() || "@*#?$!-".contains(*c) => {
                self.at += 1;
                self.expansion(span, quoted);
                Ok(())
            }
            Some(Atom::Char(_, c)) if name(*c) => {
                while self.peek().is_some_and(|(_, c)| name(c)) {
                    self.at += 1;
                }
                self.expansion(span, quoted);
                Ok(())
            }
            _ => {
                self.literal(span, '$');
                Ok(())
            }
        }
    }

    /// `$(( ... ))`, read to its closing parentheses.
    fn arithmetic(&mut self, open: &Span) -> Result<(), End> {
        let mut depth = 2;
        while depth > 0 {
            match self.next() {
                Some(Atom::Char(_, '(')) => depth += 1,
                Some(Atom::Char(_, ')')) => depth -= 1,
                Some(Atom::RawHole) => return Err(End::Stop),
                Some(_) => {}
                None => return bad(open, "unterminated arithmetic expansion"),
            }
        }
        Ok(())
    }

    /// `${ ... }`, read to its closing brace.
    fn braced(&mut self, open: &Span) -> Result<(), End> {
        let mut depth = 1;
        let mut quote = None;
        while depth > 0 {
            let c = match self.next() {
                Some(Atom::RawHole) => return Err(End::Stop),
                Some(Atom::Hole(_)) => continue,
                Some(Atom::Char(_, c)) => *c,
                None => return bad(open, "unterminated parameter expansion"),
            };
            match (quote, c) {
                (Some(q), _) if q == c => quote = None,
                (None | Some('"'), '\\') => self.at += 1,
                (None, '\'' | '"') => quote = Some(c),
                (None, '{') => depth += 1,
                (None, '}') => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    /// `$( ... )`: its inside is a script of its own.
    fn substitution(&mut self, open: &Span, quoted: bool) -> Result<(), End> {
        let inside = Lexer::new(&self.atoms[self.at..], true);
        self.at += self.nest(open, quoted, inside)?;
        Ok(())
    }

    /// A backquoted substitution, read to the next unescaped backquote.
    /// Inside it a backslash escapes only `\`, a backquote and `$`, and
    /// in double quotes `"` as well.
    fn backquoted(&mut self, open: &Span, quoted: bool) -> Result<(), End> {
        let mut body = Vec::new();
        loop {
            match self.next() {
                Some(Atom::Char(_, '`')) => break,
                Some(Atom::Char(_, '\\'))
                    if self.peek().is_some_and(|(_, c)| {
                        matches!(c, '\\' | '`' | '$') || (quoted && c == '"')
                    }) =>
                {
                    body.extend(self.next().cloned());
                }
                Some(Atom::RawHole) => return Err(End::Stop),
                Some(atom) => body.push(atom.clone()),
                None => return bad(open, "unterminated command substitution"),
            }
        }
        self.nest(open, quoted, Lexer::new(&body, false))?;
        Ok(())
    }

    /// Reads a substitution's script, and gives how many atoms it took.
    fn nest(&mut self, open: &Span, quoted: bool, mut inside: Lexer) -> Result<usize, End> {
        let end = match inside.run() {
            Err(End::Unclosed(why)) => return bad(open, why),
            Err(End::Bad(span, why)) => return Err(End::Bad(span, why)),
            end => end,
        };
        self.nested.push(inside.finish(end.is_err()));
        self.expansion(open, quoted);
        end
    }
}

// Parsing -------------------------------------------------------------------

/// Where the parser is between commands.
enum Mode {
    /// At the start of a list, or after `;`, `&` or a newline.
    Start,
    /// After `&&`, `||` or `|`: a command must follow.
    Needs(Span, &'static str),
    AfterCommand,
    /// After a group's `)`: only redirections may follow.
    AfterGroup,
}

/// A command being read.
#[derive(Default)]
struct Command {
    name: Option<ShellWord>,
    args: Vec<ShellWord>,
    /// A redirection whose target is still to come.
    redirect: Option<(Span, &'static str)>,
}

/// Reads the tokens of a script into its simple commands, or the first
/// syntax error among them.
struct Parser {
    cut: bool,
    mode: Mode,
    /// For each open group, its `(` and whether it has a command.
    groups: Vec<(Span, bool)>,
    current: Option<Command>,
    commands: Vec<SimpleCommand>,
}

/// Why reading ends before its tokens do.
enum Halt {
    Stopped,
    Problem(Span, String),
}

fn problem<T>(span: &Span, why: impl Into<String>) -> Result<T, Halt> {
    Err(Halt::Problem(span.clone(), why.into()))
}

impl Parser {
    fn new(cut: bool) -> Parser {
        Parser {
            cut,
            mode: Mode::Start,
            groups: Vec::new(),
            current: None,
            commands: Vec::new(),
        }
    }

    fn run(mut self, tokens: Vec<Token>) -> ShellReading {
        let read = tokens.into_iter().try_for_each(|t| self.token(t));
        let problem = match read.and_then(|()| self.end()) {
            Err(Halt::Problem(span, why)) => Some((span, why)),
            _ => None,
        };
        ShellReading {
            problem,
            commands: self.commands,
        }
    }

    fn token(&mut self, token: Token) -> Result<(), Halt> {
        match token {
            Token::Word(word) => {
                if self.current.is_none() && matches!(self.mode, Mode::AfterGroup) {
                    return Err(Halt::Stopped);
                }
                let command = self.command();
                if command.redirect.take().is_some() {
                } else if command.name.is_some() {
                    command.args.push(word);
                } else if is_assignment(&word.prefix) {
                } else if word.literal && RESERVED.contains(&word.prefix.as_str()) {
                    return Err(Halt::Stopped);
                } else {
                    command.name = Some(word);
                }
                Ok(())
            }
            Token::Redirect(span, text) => {
                let command = self.command();
                if let Some(earlier) = &command.redirect {
                    return missing_target(earlier);
                }
                command.redirect = Some((span, text));
                Ok(())
            }
            Token::Op(span, op) => {
                if let Some(command) = self.current.take() {
                    if op == "(" {
                        self.push(command, true);
                        return Err(Halt::Stopped);
                    }
                    if let Some(redirect) = &command.redirect {
                        return missing_target(redirect);
                    }
                    self.push(command, false);
                    self.mode = Mode::AfterCommand;
                }
                self.operator(span, op)
            }
        }
    }

    /// The command being read, begun if none is.
    fn command(&mut self) -> &mut Command {
        if self.current.is_none() {
            self.mark_group();
        }
        self.current.get_or_insert_default()
    }

    fn mark_group(&mut self) {
        if let Some((_, has_command)) = self.groups.last_mut() {
            *has_command = true;
        }
    }

    fn push(&mut self, command: Command, cut: bool) {
        let args = command.args;
        let simple = command.name.map(|name| SimpleCommand { name, args, cut });
        self.commands.extend(simple);
    }

    /// An operator between commands.
    fn operator(&mut self, span: Span, op: &'static str) -> Result<(), Halt> {
        match (op, &self.mode) {
            ("\n", Mode::Needs(..) | Mode::Start) => {}
            ("\n", _) => {
                return problem(
                    &span,
                    "a newline after a command starts another one, and only the exit code of the \
                     last is checked: join them with '&&', or run each as a command of its own",
                );
            }
            ("(", Mode::Start | Mode::Needs(..)) => {
                self.mark_group();
                self.groups.push((span, false));
                self.mode = Mode::Start;
            }
            ("(", _) => return Err(Halt::Stopped),
            (")", mode) => {
                let Some((open, has_command)) = self.groups.last() else {
                    return problem(&span, "')' has no '(' to close");
                };
                if let Mode::Needs(at, op) = mode {
                    return not_followed(at, op);
                }
                if !has_command {
                    return problem(&open.to(&span), "a group must contain a command");
                }
                self.groups.pop();
                self.mode = Mode::AfterGroup;
            }
            (";;", _) => {
                return problem(
                    &span,
                    "';;' ends a case clause, and there is no case clause here",
                );
            }
            (_, Mode::Start) => {
                return problem(&span, format!("'{op}' has no command before it"));
            }
            (_, Mode::Needs(at, op)) => return not_followed(at, op),
            ("&&" | "||" | "|", _) => self.mode = Mode::Needs(span, op),
            _ => self.mode = Mode::Start,
        }
        Ok(())
    }

    fn end(&mut self) -> Result<(), Halt> {
        if let Some(command) = self.current.take() {
            match &command.redirect {
                Some(redirect) if !self.cut => return missing_target(redirect),
                _ => self.push(command, self.cut),
            }
            self.mode = Mode::AfterCommand;
        }
        match (&self.mode, self.groups.last()) {
            _ if self.cut => Ok(()),
            (Mode::Needs(at, op), _) => not_followed(at, op),
            (_, Some((open, _))) => problem(open, "unterminated group"),
            _ => Ok(()),
        }
    }
}

fn not_followed(span: &Span, op: &str) -> Result<(), Halt> {
    problem(span, format!("'{op}' is not followed by a command"))
}

fn missing_target((span, op): &(Span, &str)) -> Result<(), Halt> {
    problem(span, format!("the redirection '{op}' has no target"))
}

/// Why a lask operator written in a command string is a mistake: the
/// shell reads it as two operators of its own.
fn lask_operator(op: &str) -> String {
    let example = if op == "<|" {
        "f <| ${ ... }"
    } else {
        "${ ... } |> f"
    };
    format!(
        "'{op}' is a lask operator, which a command string hands to the shell: to apply it to \
         the command's output, close the command with braces first, as in {example}"
    )
}

/// Words that open a compound command or change how the rest is read in
/// some shell. Reading stops at any of them in command position.
const RESERVED: &[&str] = &[
    "if", "then", "else", "elif", "fi", "do", "done", "case", "esac", "while", "until", "for", "{",
    "}", "!", "[[", "]]", "function", "select", "time", "coproc",
];
