//! The server itself: JSON-RPC over stdin and stdout, the documents that
//! the editor has open, and its settings.
//!
//! Messages are answered one after the other, in the order they come, so
//! that each answer is of the document as it was when it was asked for.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};

use lask_check::deps::file::PROJECT_FILE;
use lask_check::paths::{directory, join};
use lask_compile::editor::EditorCache;
use lask_syntax::json::Json;

use crate::completion::triggered_completion;
use crate::diagnostics::{document_diagnostics, formatting_edits, quick_fixes};
use crate::document::Document;
use crate::hints::inlay_hints;
use crate::hover::hover;
use crate::navigation::{definitions, prepare_rename, references, rename};
use crate::outline::document_symbols;
use crate::protocol::{
    CodeAction, CompletionItem, Diagnostic, DocumentSymbol, InlayHint, Location, Position, Range,
    TextEdit, file_uri, uri_path,
};
use crate::signature::signature_help;
use crate::tokens::{TokenKind, encoded, semantic_tokens};

/// The settings that an editor gives under `lask` (spec 11.13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Whether the environment that dispatch finds for a command is shown
    /// (spec 10.9).
    pub inlay_hints: bool,
}

impl Default for Config {
    fn default() -> Config {
        Config { inlay_hints: true }
    }
}

impl Config {
    /// These settings with those that a value gives. One it leaves out
    /// stays as it is, and what is no object gives none.
    ///
    /// # Errors
    /// A setting that is not of its type.
    pub fn updated(self, settings: &Json) -> Result<Config, String> {
        match settings.get("inlayHints") {
            None | Some(Json::Null) => Ok(self),
            Some(Json::Bool(inlay_hints)) => Ok(Config {
                inlay_hints: *inlay_hints,
            }),
            Some(other) => Err(format!("lask.inlayHints must be a boolean, not {other}")),
        }
    }
}

/// Serves an editor on stdin and stdout until it says `exit` or closes
/// its end. Gives the exit code of the process, which the protocol asks to
/// be 1 on an `exit` without a `shutdown` before it.
///
/// # Errors
/// What keeps the two from being read or written.
pub fn serve() -> io::Result<u8> {
    let mut server = Server {
        out: io::stdout().lock(),
        cache: EditorCache::default(),
        documents: BTreeMap::new(),
        config: Config::default(),
        state: State::Started,
        can: Abilities::default(),
        requests: 0,
    };
    let mut input = io::stdin().lock();
    while let Some(body) = read_message(&mut input)? {
        let message = match Json::parse(&body) {
            Ok(message) => message,
            Err(problem) => {
                let error = Failure::new(Failure::PARSE, problem);
                server.respond(Json::Null, Err(error))?;
                continue;
            }
        };
        if message.get("method").and_then(Json::as_str) == Some("exit") {
            return Ok(u8::from(server.state != State::ShutDown));
        }
        server.take(&message)?;
    }
    Ok(0)
}

/// The body of the next message, or none at the end of the input.
fn read_message(input: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
    let invalid = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why);
    let length: usize = length.ok_or_else(|| invalid("a message without a Content-Length"))?;
    let mut body = Vec::new();
    input.take(length as u64).read_to_end(&mut body)?;
    if body.len() < length {
        return Ok(None);
    }
    let body = String::from_utf8(body);
    body.map(Some)
        .map_err(|_| invalid("a message that is not UTF-8"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Before the editor has said `initialize`.
    Started,
    Running,
    ShutDown,
}

/// What the editor can be asked, as it says itself.
#[derive(Default)]
struct Abilities {
    refresh_hints: bool,
    give_settings: bool,
    /// Whether it tells of changed settings once it is asked to.
    register_settings: bool,
}

struct Open {
    text: String,
    version: Option<i64>,
}

/// An error that answers a request.
struct Failure {
    code: i64,
    message: String,
}

impl Failure {
    const PARSE: i64 = -32700;
    const INVALID_REQUEST: i64 = -32600;
    const METHOD_NOT_FOUND: i64 = -32601;
    const INVALID_PARAMS: i64 = -32602;
    const NOT_INITIALIZED: i64 = -32002;
    const REQUEST_FAILED: i64 = -32803;

    fn new(code: i64, message: impl Into<String>) -> Failure {
        let message = message.into();
        Failure { code, message }
    }
}

type Answer = Result<Json, Failure>;

struct Server<W> {
    out: W,
    cache: EditorCache,
    /// The open documents, by their URIs.
    documents: BTreeMap<String, Open>,
    config: Config,
    state: State,
    can: Abilities,
    /// How many requests this side has made.
    requests: i64,
}

/// The id of the request for the settings of the editor. The answers to
/// the others say nothing.
const SETTINGS: &str = "settings";

impl<W: Write> Server<W> {
    fn take(&mut self, message: &Json) -> io::Result<()> {
        let params = message.get("params").unwrap_or(&Json::Null);
        let id = message.get("id");
        match (message.get("method").and_then(Json::as_str), id) {
            (Some(method), Some(id)) => {
                let answer = self.request(method, params);
                self.respond(id.clone(), answer)
            }
            (Some(method), None) if self.state == State::Running => self.notified(method, params),
            // An answer.
            (None, Some(id)) if id.as_str() == Some(SETTINGS) => {
                let settings = message.get("result").and_then(Json::as_array);
                match settings.and_then(<[Json]>::first) {
                    Some(settings) => self.configure(settings),
                    None => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    fn send(&mut self, message: Vec<(&str, Json)>) -> io::Result<()> {
        let version = ("jsonrpc", Json::string("2.0"));
        let body = Json::object(message.into_iter().chain([version])).to_string();
        write!(self.out, "Content-Length: {}\r\n\r\n{body}", body.len())?;
        self.out.flush()
    }

    fn respond(&mut self, id: Json, answer: Answer) -> io::Result<()> {
        let answer = match answer {
            Ok(result) => ("result", result),
            Err(failure) => {
                let fields = [
                    ("code", Json::Number(failure.code.into())),
                    ("message", Json::string(failure.message)),
                ];
                ("error", Json::object(fields))
            }
        };
        self.send(vec![("id", id), answer])
    }

    fn notify(&mut self, method: &str, params: Json) -> io::Result<()> {
        self.send(vec![("method", Json::string(method)), ("params", params)])
    }

    fn ask(&mut self, id: Option<&str>, method: &str, params: Json) -> io::Result<()> {
        self.requests += 1;
        let id = match id {
            Some(id) => Json::string(id),
            None => Json::Number(self.requests.into()),
        };
        self.send(vec![
            ("id", id),
            ("method", Json::string(method)),
            ("params", params),
        ])
    }

    fn request(&mut self, method: &str, params: &Json) -> Answer {
        match self.state {
            State::Started if method != "initialize" => {
                let why = "the server is not initialized";
                return Err(Failure::new(Failure::NOT_INITIALIZED, why));
            }
            State::ShutDown => {
                let why = "the server is shutting down";
                return Err(Failure::new(Failure::INVALID_REQUEST, why));
            }
            _ => {}
        }
        match method {
            "initialize" => Ok(self.initialize(params)),
            "shutdown" => {
                self.state = State::ShutDown;
                Ok(Json::Null)
            }
            _ => match method.strip_prefix("textDocument/") {
                Some(feature) => self.feature(feature, params),
                None => Err(unknown(method)),
            },
        }
    }

    fn initialize(&mut self, params: &Json) -> Json {
        self.state = State::Running;
        let can = |path: &str| {
            let capabilities = params.get("capabilities");
            let found = path
                .split('.')
                .try_fold(capabilities?, |json, k| json.get(k));
            found.filter(|a| **a == Json::Bool(true))
        };
        self.can = Abilities {
            refresh_hints: can("workspace.inlayHint.refreshSupport").is_some(),
            give_settings: can("workspace.configuration").is_some(),
            register_settings: can("workspace.didChangeConfiguration.dynamicRegistration")
                .is_some(),
        };
        if let Some(options) = params.get("initializationOptions") {
            let given = self.config.updated(section(options));
            self.config = given.unwrap_or(self.config);
        }
        Json::object([
            ("capabilities", capabilities()),
            (
                "serverInfo",
                Json::object([
                    ("name", Json::string("lask")),
                    ("version", Json::string(env!("CARGO_PKG_VERSION"))),
                ]),
            ),
        ])
    }

    fn notified(&mut self, method: &str, params: &Json) -> io::Result<()> {
        let uri = uri_of(params);
        match (method, uri) {
            ("initialized", _) => {
                if self.can.register_settings {
                    let registration = Json::object([
                        ("id", Json::string(SETTINGS)),
                        ("method", Json::string("workspace/didChangeConfiguration")),
                    ]);
                    let params = Json::object([("registrations", Json::Array(vec![registration]))]);
                    self.ask(None, "client/registerCapability", params)?;
                }
                self.ask_settings()
            }
            ("workspace/didChangeConfiguration", _) => {
                match params.get("settings") {
                    Some(settings) if settings.get("lask").is_some() => {
                        self.configure(section(settings))
                    }
                    // It says that they changed, and not to what.
                    _ => self.ask_settings(),
                }
            }
            ("textDocument/didOpen", Some(uri)) => {
                let document = params.get("textDocument");
                let text = document.and_then(|d| d.get("text")?.as_str());
                let open = Open {
                    text: text.unwrap_or_default().into(),
                    version: version_of(params),
                };
                self.documents.insert(uri.into(), open);
                self.publish(uri)
            }
            ("textDocument/didChange", Some(uri)) => {
                if let Some(open) = self.documents.get_mut(uri) {
                    let changes = params.get("contentChanges").and_then(Json::as_array);
                    for change in changes.unwrap_or_default() {
                        open.change(change);
                    }
                    open.version = version_of(params).or(open.version);
                }
                self.publish(uri)
            }
            ("textDocument/didSave", Some(uri)) => self.publish(uri),
            // Otherwise every document opened in a session would stay
            // compiled until its end.
            ("textDocument/didClose", Some(uri)) => {
                self.documents.remove(uri);
                let path = Document::new(&uri_path(uri), "").path;
                self.cache.forget(&path);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Asks for the settings, if the editor can be asked. Its answer comes
    /// when it comes.
    fn ask_settings(&mut self) -> io::Result<()> {
        if !self.can.give_settings {
            return Ok(());
        }
        let item = Json::object([("section", Json::string("lask"))]);
        let params = Json::object([("items", Json::Array(vec![item]))]);
        self.ask(Some(SETTINGS), "workspace/configuration", params)
    }

    /// Takes new settings. One that turns the hints on or off changes them
    /// all, so the editor is asked to fetch them again.
    fn configure(&mut self, settings: &Json) -> io::Result<()> {
        match self.config.updated(settings) {
            Ok(config) if config != self.config => {
                self.config = config;
                if self.can.refresh_hints {
                    self.ask(None, "workspace/inlayHint/refresh", Json::Null)?;
                }
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(problem) => {
                let params = Json::object([
                    // A warning.
                    ("type", Json::Number(2i64.into())),
                    ("message", Json::string(problem)),
                ]);
                self.notify("window/logMessage", params)
            }
        }
    }

    /// Tells what is wrong with a document, and with its project file, where
    /// that is cleared once it is right again (spec 5).
    fn publish(&mut self, uri: &str) -> io::Result<()> {
        let Some(open) = self.documents.get(uri) else {
            return Ok(());
        };
        let path = uri_path(uri);
        let document = Document::new(&path, &open.text);
        let found = document_diagnostics(&mut self.cache, &document);
        let version = open.version;
        let project = file_uri(&join(directory(&document.path), PROJECT_FILE));
        self.publish_to(uri, version, &found.document)?;
        self.publish_to(&project, None, &found.project)
    }

    fn publish_to(
        &mut self,
        uri: &str,
        version: Option<i64>,
        found: &[Diagnostic],
    ) -> io::Result<()> {
        /// More than anyone reads.
        const SHOWN: usize = 100;
        let shown = found.iter().take(SHOWN).map(Diagnostic::to_json);
        let mut params = vec![
            ("uri", Json::string(uri)),
            ("diagnostics", Json::Array(shown.collect())),
        ];
        params.extend(version.map(|v| ("version", Json::Number(v.into()))));
        self.notify("textDocument/publishDiagnostics", Json::object(params))
    }

    /// Answers a request about a document. About one that is not open there
    /// is nothing to say, which is no error.
    fn feature(&mut self, feature: &str, params: &Json) -> Answer {
        let invalid = |what| Failure::new(Failure::INVALID_PARAMS, format!("no {what} given"));
        let uri = uri_of(params).ok_or_else(|| invalid("textDocument"))?;
        let given = params.get("position").and_then(Position::from_json);
        let position = || given.ok_or_else(|| invalid("position"));
        let open = self.documents.get(uri);
        let path = uri_path(uri);
        let doc = open.map(|open| Document::new(&path, &open.text));
        let cache = &mut self.cache;
        Ok(match feature {
            "semanticTokens/full" => {
                let tokens = doc.and_then(|d| semantic_tokens(cache, &d).ok());
                let data = encoded(&tokens.unwrap_or_default()).into_iter();
                let data = data.map(|n| Json::Number(i64::from(n).into()));
                Json::object([("data", Json::Array(data.collect()))])
            }
            "inlayHint" => {
                let range = params.get("range").and_then(Range::from_json);
                let range = range.ok_or_else(|| invalid("range"))?;
                let doc = doc.filter(|_| self.config.inlay_hints);
                list(
                    doc.map(|d| inlay_hints(cache, &d, range)),
                    InlayHint::to_json,
                )
            }
            "hover" => {
                let at = position()?;
                let found = doc.and_then(|d| hover(cache, &d, at));
                found.map_or(Json::Null, |h| h.to_json())
            }
            "completion" => {
                let at = position()?;
                let context = params.get("context");
                let trigger = context.and_then(|c| c.get("triggerCharacter")?.as_str());
                list(
                    doc.map(|d| triggered_completion(cache, &d, at, trigger)),
                    CompletionItem::to_json,
                )
            }
            "definition" => {
                let at = position()?;
                list(doc.map(|d| definitions(cache, &d, at)), Location::to_json)
            }
            "references" => {
                let at = position()?;
                let context = params.get("context");
                let declaration = context.and_then(|c| c.get("includeDeclaration"));
                let declaration = declaration == Some(&Json::Bool(true));
                list(
                    doc.map(|d| references(cache, &d, at, declaration)),
                    Location::to_json,
                )
            }
            "prepareRename" => {
                let at = position()?;
                let Some(doc) = doc else {
                    return Ok(Json::Null);
                };
                let (range, name) = prepare_rename(cache, &doc, at).map_err(refused)?;
                Json::object([
                    ("range", range.to_json()),
                    ("placeholder", Json::string(name)),
                ])
            }
            "rename" => {
                let at = position()?;
                let new = params.get("newName").and_then(Json::as_str);
                let new = new.ok_or_else(|| invalid("newName"))?;
                let Some(doc) = doc else {
                    return Ok(Json::Null);
                };
                let edit = rename(cache, &doc, at, new).map_err(refused)?;
                edit.to_json()
            }
            "documentSymbol" => list(
                doc.map(|d| document_symbols(cache, &d)),
                DocumentSymbol::to_json,
            ),
            "signatureHelp" => {
                let at = position()?;
                let found = doc.and_then(|d| signature_help(cache, &d, at));
                found.map_or(Json::Null, |h| h.to_json())
            }
            "codeAction" => {
                let context = params.get("context");
                let given = context.and_then(|c| c.get("diagnostics")?.as_array());
                let given = given.unwrap_or_default().iter();
                let given: Vec<Diagnostic> = given.filter_map(Diagnostic::from_json).collect();
                list(
                    doc.map(|d| quick_fixes(uri, &d, &given)),
                    CodeAction::to_json,
                )
            }
            "formatting" => list(doc.map(|d| formatting_edits(&d)), TextEdit::to_json),
            _ => return Err(unknown(&format!("textDocument/{feature}"))),
        })
    }
}

fn unknown(method: &str) -> Failure {
    let why = format!("lask does not answer '{method}'");
    Failure::new(Failure::METHOD_NOT_FOUND, why)
}

fn refused(why: String) -> Failure {
    Failure::new(Failure::REQUEST_FAILED, why)
}

fn list<T>(items: Option<Vec<T>>, json: impl Fn(&T) -> Json) -> Json {
    Json::Array(items.unwrap_or_default().iter().map(json).collect())
}

/// The URI of the document that a message is about.
fn uri_of(params: &Json) -> Option<&str> {
    params.get("textDocument")?.get("uri")?.as_str()
}

fn version_of(params: &Json) -> Option<i64> {
    params.get("textDocument")?.get("version")?.as_i64()
}

/// The settings of Lask, of an editor that gives all of its own or only
/// those.
fn section(settings: &Json) -> &Json {
    settings.get("lask").unwrap_or(settings)
}

impl Open {
    /// Applies a change: of a range, or else of the whole text.
    fn change(&mut self, change: &Json) {
        let text = change.get("text").and_then(Json::as_str);
        let text = text.unwrap_or_default();
        match change.get("range").and_then(Range::from_json) {
            Some(range) => {
                let start = self.offset(range.start);
                let end = self.offset(range.end).max(start);
                self.text.replace_range(start..end, text);
            }
            None => self.text = text.into(),
        }
    }

    /// Where a position is in the text, in bytes. One past the end of its
    /// line is that end, and one past the last line the end of the text.
    fn offset(&self, at: Position) -> usize {
        let mut lines = self.text.split_inclusive('\n');
        let before: usize = lines.by_ref().take(at.line as usize).map(str::len).sum();
        let line = lines.next().unwrap_or("");
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut units = 0;
        for (i, c) in line.char_indices() {
            units += c.len_utf16() as u32;
            if units > at.character {
                return before + i;
            }
        }
        before + line.len()
    }
}

fn capabilities() -> Json {
    let yes = || Json::Bool(true);
    let strings = |items: &[&str]| Json::Array(items.iter().map(|s| Json::string(*s)).collect());
    let kinds = TokenKind::LEGEND.map(|(_, name)| name);
    let legend = Json::object([
        ("tokenTypes", strings(&kinds)),
        ("tokenModifiers", strings(&[])),
    ]);
    Json::object([
        (
            "textDocumentSync",
            Json::object([
                ("openClose", yes()),
                // Each change as the range it replaces.
                ("change", Json::Number(2i64.into())),
                ("save", Json::object([("includeText", Json::Bool(false))])),
            ]),
        ),
        (
            "completionProvider",
            // A space only brings what a command offers next.
            Json::object([(
                "triggerCharacters",
                strings(&[".", "-", "=", "(", ",", " "]),
            )]),
        ),
        (
            "signatureHelpProvider",
            Json::object([
                ("triggerCharacters", strings(&["(", ","])),
                ("retriggerCharacters", strings(&["="])),
            ]),
        ),
        (
            "codeActionProvider",
            Json::object([("codeActionKinds", strings(&["quickfix"]))]),
        ),
        (
            "semanticTokensProvider",
            Json::object([("legend", legend), ("full", yes())]),
        ),
        ("renameProvider", Json::object([("prepareProvider", yes())])),
        ("hoverProvider", yes()),
        ("inlayHintProvider", yes()),
        ("definitionProvider", yes()),
        ("referencesProvider", yes()),
        ("documentSymbolProvider", yes()),
        ("documentFormattingProvider", yes()),
    ])
}
