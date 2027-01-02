//! The part of the Language Server Protocol that Lask speaks: its types,
//! written to JSON and, where an editor sends them, read from it.

use std::sync::Arc;

use lask_syntax::json::Json;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Location {
    pub uri: String,
    pub range: Range,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range,
    pub new_text: String,
}

/// The edits of each document, by its URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceEdit(pub Vec<(String, Vec<TextEdit>)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error = 1,
    Warning = 2,
    Information = 3,
    Hint = 4,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub range: Range,
    pub severity: Option<Severity>,
    pub code: Option<String>,
    pub source: Option<String>,
    pub message: String,
    /// The names that may have been meant (spec 14.3), which the editor
    /// gives back when it asks for quick fixes.
    pub suggestions: Vec<String>,
}

/// A quick fix of a diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeAction {
    pub title: String,
    pub diagnostic: Diagnostic,
    pub is_preferred: bool,
    pub edit: WorkspaceEdit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hover {
    /// In Markdown.
    pub contents: String,
    pub range: Range,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlayHint {
    pub position: Position,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Function = 3,
    Field = 5,
    Variable = 6,
    Class = 7,
    Interface = 8,
    Module = 9,
    Property = 10,
    Value = 12,
    Keyword = 14,
    Constant = 21,
    TypeParameter = 25,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: Arc<str>,
    pub kind: CompletionKind,
    pub detail: Option<String>,
    pub documentation: Option<Arc<str>>,
    pub sort_text: String,
    pub filter_text: Option<Arc<str>>,
    pub insert_text: Option<String>,
    pub text_edit: Option<TextEdit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Module = 2,
    Class = 5,
    Method = 6,
    Interface = 11,
    Function = 12,
    Variable = 13,
    Constant = 14,
    Object = 19,
    Event = 24,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSymbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub range: Range,
    pub selection_range: Range,
    pub children: Vec<DocumentSymbol>,
}

/// The signature of the one call a position is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureHelp {
    pub label: String,
    /// Where each parameter is in the label, in UTF-16 code units.
    pub parameters: Vec<(u32, u32)>,
    pub documentation: Option<String>,
    pub active_parameter: Option<usize>,
}

fn number(n: impl Into<i64>) -> Json {
    Json::Number(n.into().into())
}

fn array<T>(items: &[T], json: impl Fn(&T) -> Json) -> Json {
    Json::Array(items.iter().map(json).collect())
}

/// An object without the fields that have no value.
fn object<const N: usize>(fields: [(&str, Option<Json>); N]) -> Json {
    let given = fields.into_iter().filter_map(|(k, v)| Some((k, v?)));
    Json::object(given)
}

fn string(text: &str) -> Option<Json> {
    Some(Json::string(text))
}

fn markdown(text: &str) -> Json {
    Json::object([
        ("kind", Json::string("markdown")),
        ("value", Json::string(text)),
    ])
}

fn natural(json: &Json) -> Option<u32> {
    json.as_i64()?.try_into().ok()
}

impl Position {
    pub fn to_json(self) -> Json {
        Json::object([
            ("line", number(self.line)),
            ("character", number(self.character)),
        ])
    }

    pub fn from_json(json: &Json) -> Option<Position> {
        Some(Position {
            line: natural(json.get("line")?)?,
            character: natural(json.get("character")?)?,
        })
    }
}

impl Range {
    pub fn to_json(self) -> Json {
        Json::object([("start", self.start.to_json()), ("end", self.end.to_json())])
    }

    pub fn from_json(json: &Json) -> Option<Range> {
        Some(Range {
            start: Position::from_json(json.get("start")?)?,
            end: Position::from_json(json.get("end")?)?,
        })
    }
}

impl Location {
    pub fn to_json(&self) -> Json {
        Json::object([
            ("uri", Json::string(&*self.uri)),
            ("range", self.range.to_json()),
        ])
    }
}

impl TextEdit {
    pub fn to_json(&self) -> Json {
        Json::object([
            ("range", self.range.to_json()),
            ("newText", Json::string(&*self.new_text)),
        ])
    }
}

impl WorkspaceEdit {
    pub fn to_json(&self) -> Json {
        let changes = self.0.iter();
        let changes = changes.map(|(uri, edits)| (&**uri, array(edits, TextEdit::to_json)));
        Json::object([("changes", Json::object(changes))])
    }
}

impl Diagnostic {
    pub fn to_json(&self) -> Json {
        let suggestions = &self.suggestions;
        object([
            ("range", Some(self.range.to_json())),
            ("severity", self.severity.map(|s| number(s as i64))),
            ("code", self.code.as_deref().and_then(string)),
            ("source", self.source.as_deref().and_then(string)),
            ("message", string(&self.message)),
            (
                "data",
                (!suggestions.is_empty()).then(|| array(suggestions, |s| Json::string(&**s))),
            ),
        ])
    }

    pub fn from_json(json: &Json) -> Option<Diagnostic> {
        let text = |key: &str| Some(json.get(key)?.as_str()?.to_string());
        let severity = match json.get("severity").and_then(Json::as_i64) {
            Some(1) => Some(Severity::Error),
            Some(2) => Some(Severity::Warning),
            Some(3) => Some(Severity::Information),
            Some(4) => Some(Severity::Hint),
            _ => None,
        };
        let data = json.get("data").and_then(Json::as_array).unwrap_or(&[]);
        Some(Diagnostic {
            range: Range::from_json(json.get("range")?)?,
            severity,
            code: text("code"),
            source: text("source"),
            message: text("message")?,
            suggestions: data
                .iter()
                .filter_map(|s| Some(s.as_str()?.to_string()))
                .collect(),
        })
    }
}

impl CodeAction {
    pub fn to_json(&self) -> Json {
        Json::object([
            ("title", Json::string(&*self.title)),
            ("kind", Json::string("quickfix")),
            ("diagnostics", Json::Array(vec![self.diagnostic.to_json()])),
            ("isPreferred", Json::Bool(self.is_preferred)),
            ("edit", self.edit.to_json()),
        ])
    }
}

impl Hover {
    pub fn to_json(&self) -> Json {
        Json::object([
            ("contents", markdown(&self.contents)),
            ("range", self.range.to_json()),
        ])
    }
}

impl InlayHint {
    pub fn to_json(&self) -> Json {
        Json::object([
            ("position", self.position.to_json()),
            ("label", Json::string(&*self.label)),
        ])
    }
}

impl CompletionItem {
    pub fn to_json(&self) -> Json {
        object([
            ("label", string(&self.label)),
            ("kind", Some(number(self.kind as i64))),
            ("detail", self.detail.as_deref().and_then(string)),
            (
                "documentation",
                self.documentation.as_deref().and_then(string),
            ),
            ("sortText", string(&self.sort_text)),
            ("filterText", self.filter_text.as_deref().and_then(string)),
            ("insertText", self.insert_text.as_deref().and_then(string)),
            ("textEdit", self.text_edit.as_ref().map(TextEdit::to_json)),
        ])
    }
}

impl DocumentSymbol {
    pub fn to_json(&self) -> Json {
        let children = &self.children;
        object([
            ("name", string(&self.name)),
            ("detail", self.detail.as_deref().and_then(string)),
            ("kind", Some(number(self.kind as i64))),
            ("range", Some(self.range.to_json())),
            ("selectionRange", Some(self.selection_range.to_json())),
            (
                "children",
                (!children.is_empty()).then(|| array(children, DocumentSymbol::to_json)),
            ),
        ])
    }
}

impl SignatureHelp {
    pub fn to_json(&self) -> Json {
        let active = self.active_parameter.map(|i| number(i as i64));
        let parameter = |(from, to): &(u32, u32)| {
            let label = Json::Array(vec![number(*from), number(*to)]);
            Json::object([("label", label)])
        };
        let signature = object([
            ("label", string(&self.label)),
            ("documentation", self.documentation.as_deref().map(markdown)),
            ("parameters", Some(array(&self.parameters, parameter))),
            ("activeParameter", active.clone()),
        ]);
        object([
            ("signatures", Some(Json::Array(vec![signature]))),
            ("activeSignature", Some(number(0))),
            ("activeParameter", active),
        ])
    }
}

/// The URI of a file.
///
/// ```
/// use lask_lsp::protocol::file_uri;
/// assert_eq!(file_uri("/tmp/a b/é.lask"), "file:///tmp/a%20b/%C3%A9.lask");
/// ```
pub fn file_uri(path: &str) -> String {
    let mut out = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b.into());
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The path of the file a URI names. Imports are read relative to it. A
/// URI that names no file, as that of an unsaved document, is its own.
///
/// ```
/// use lask_lsp::protocol::uri_path;
/// assert_eq!(uri_path("file:///tmp/a%20b/main.lask"), "/tmp/a b/main.lask");
/// assert_eq!(uri_path("untitled:Untitled-1"), "untitled:Untitled-1");
/// ```
pub fn uri_path(uri: &str) -> String {
    let file = uri.strip_prefix("file://");
    let path = file.and_then(|rest| Some(&rest[rest.find('/')?..]));
    path.and_then(percent_decoded).unwrap_or_else(|| uri.into())
}

fn percent_decoded(text: &str) -> Option<String> {
    let mut bytes = text.bytes();
    let mut out = Vec::new();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let mut digit = || char::from(bytes.next()?).to_digit(16);
            out.push((digit()? * 16 + digit()?) as u8);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}
