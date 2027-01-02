//! The language server spoken to as an editor does, in JSON-RPC over stdin
//! and stdout: what only the running server shows, such as documents kept
//! in step with edits and how it ends. What the features answer is tested
//! in `lask-lsp`.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use lask_syntax::json::Json;
use lask_testing::files::TempDir;

/// Long enough for a busy machine.
const PATIENCE: Duration = Duration::from_secs(30);

struct Server {
    child: Child,
    input: Option<ChildStdin>,
    messages: Receiver<Json>,
    /// Those read while waiting for another.
    seen: Vec<Json>,
    requests: i64,
    dir: TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn json(text: &str) -> Json {
    Json::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
}

/// What is at a path of keys, each ended by a space.
fn at<'j>(json: &'j Json, path: &str) -> Option<&'j Json> {
    path.split(' ').try_fold(json, |j, key| j.get(key))
}

impl Server {
    fn start() -> Server {
        let dir = TempDir::new();
        let mut child = Command::new(env!("CARGO_BIN_EXE_lask"))
            .args(["lsp", "serve"])
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = channel();
        thread::spawn(move || {
            while let Some(message) = read_message(&mut output) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Server {
            input: child.stdin.take(),
            child,
            messages,
            seen: vec![],
            requests: 0,
            dir,
        }
    }

    /// One that the editor has initialized.
    fn initialized() -> Server {
        let mut server = Server::start();
        server.initialize("{}");
        server
    }

    fn initialize(&mut self, capabilities: &str) -> Json {
        let root = self.uri("");
        let answer = self.request(
            "initialize",
            &format!(r#"{{"processId":null,"rootUri":"{root}","capabilities":{capabilities}}}"#),
        );
        self.notify("initialized", "{}");
        answer
    }

    fn send(&mut self, body: &str) {
        let input = self.input.as_mut().unwrap();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        input.flush().unwrap();
    }

    fn notify(&mut self, method: &str, params: &str) {
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#
        ));
    }

    fn request(&mut self, method: &str, params: &str) -> Json {
        self.requests += 1;
        let id = self.requests;
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#
        ));
        let id = json(&id.to_string());
        self.wait_for(|m| m.get("id") == Some(&id) && m.get("method").is_none())
    }

    /// The first such message, of those already read and those to come.
    fn wait_for(&mut self, wanted: impl Fn(&Json) -> bool) -> Json {
        if let Some(i) = self.seen.iter().position(&wanted) {
            return self.seen.remove(i);
        }
        loop {
            let message = self.messages.recv_timeout(PATIENCE);
            let message = message.expect("no such message from the server");
            if wanted(&message) {
                return message;
            }
            self.seen.push(message);
        }
    }

    fn uri(&self, file: &str) -> String {
        format!("file://{}", self.dir.join(file))
    }

    /// Opens a document, and gives what is wrong with it.
    fn open(&mut self, file: &str, text: &str) -> Vec<Json> {
        self.dir.write(file, text);
        let uri = self.uri(file);
        let text = Json::string(text);
        self.notify(
            "textDocument/didOpen",
            &format!(
                r#"{{"textDocument":{{"uri":"{uri}","languageId":"lask","version":1,"text":{text}}}}}"#
            ),
        );
        self.diagnostics(file)
    }

    /// Replaces a part of the first line of `main.lask`.
    fn edit(&mut self, from: u32, to: u32, text: &str) -> Vec<Json> {
        let uri = self.uri("main.lask");
        let text = Json::string(text);
        let range = format!(r#"{{"start":{},"end":{}}}"#, pos(0, from), pos(0, to));
        self.notify(
            "textDocument/didChange",
            &format!(
                r#"{{"textDocument":{{"uri":"{uri}","version":2}},"contentChanges":[{{"range":{range},"text":{text}}}]}}"#
            ),
        );
        self.diagnostics("main.lask")
    }

    /// What is next published for a document.
    fn diagnostics(&mut self, file: &str) -> Vec<Json> {
        let uri = Json::string(self.uri(file));
        let published = Json::string("textDocument/publishDiagnostics");
        let message = self
            .wait_for(|m| m.get("method") == Some(&published) && at(m, "params uri") == Some(&uri));
        let found = at(&message, "params diagnostics").and_then(Json::as_array);
        found.unwrap().to_vec()
    }

    /// Asks something about a document, with more parameters.
    fn about(&mut self, file: &str, method: &str, more: &str) -> Json {
        let uri = self.uri(file);
        self.request(
            &format!("textDocument/{method}"),
            &format!(r#"{{"textDocument":{{"uri":"{uri}"}}{more}}}"#),
        )
    }

    /// Asks something about a position of `main.lask`.
    fn at(&mut self, method: &str, line: u32, character: u32) -> Json {
        let more = format!(r#","position":{}"#, pos(line, character));
        self.about("main.lask", method, &more)
    }

    fn exit(&mut self) -> ExitStatus {
        for _ in 0..PATIENCE.as_millis() / 10 {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the server does not end");
    }
}

fn read_message(output: &mut impl BufRead) -> Option<Json> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if output.read_line(&mut line).ok()? == 0 {
            return None;
        }
        match line.trim_end() {
            "" => break,
            header => {
                if let Some(n) = header.strip_prefix("Content-Length: ") {
                    length = n.parse().ok();
                }
            }
        }
    }
    let mut body = vec![0; length.expect("no Content-Length")];
    output.read_exact(&mut body).ok()?;
    Some(json(std::str::from_utf8(&body).unwrap()))
}

fn pos(line: u32, character: u32) -> Json {
    json(&format!(r#"{{"line":{line},"character":{character}}}"#))
}

fn result(answer: &Json) -> &[Json] {
    let found = answer.get("result").and_then(Json::as_array);
    found.unwrap_or_else(|| panic!("no list: {answer}"))
}

const GREET: &str = "greet(name: String): String = \"hi #{name}\"\nf(): String = greet(\"a\")\n";

#[test]
fn announces_what_it_provides() {
    let mut server = Server::start();
    let answer = server.initialize("{}");
    let provides = at(&answer, "result capabilities").unwrap();
    for provided in [
        "textDocumentSync",
        "hoverProvider",
        "completionProvider",
        "documentFormattingProvider",
        "codeActionProvider",
        "semanticTokensProvider",
        "inlayHintProvider",
        "definitionProvider",
        "referencesProvider",
        "renameProvider",
        "documentSymbolProvider",
        "signatureHelpProvider",
    ] {
        let found = provides.get(provided);
        assert!(found.is_some_and(|p| *p != Json::Null), "{provided}");
    }
    for (path, wanted) in [
        ("textDocumentSync change", "2"),
        (
            "completionProvider triggerCharacters",
            r#"[".","-","=","(",","," "]"#,
        ),
        ("renameProvider prepareProvider", "true"),
        ("signatureHelpProvider triggerCharacters", r#"["(",","]"#),
    ] {
        assert_eq!(at(provides, path), Some(&json(wanted)), "{path}");
    }
}

#[test]
fn publishes_the_errors_of_a_document_with_their_code() {
    let mut server = Server::initialized();
    let found = server.open("main.lask", "f(): Number = nope\n");
    assert_eq!(found.len(), 1);
    let code = found[0].get("code").and_then(Json::as_str);
    assert_eq!(code, Some("E-NAME-UNDEFINED"));
    assert_eq!(at(&found[0], "range start"), Some(&pos(0, 14)));
}

#[test]
fn keeps_the_document_in_step_with_edits() {
    let mut server = Server::initialized();
    server.open("main.lask", "f(): Number = nope\n");
    assert_eq!(server.edit(14, 18, "1"), []);
}

#[test]
fn counts_positions_in_utf_16_units_both_ways() {
    let mut server = Server::initialized();
    // The emoji is two units, so that the name after it starts at 11.
    let found = server.open("main.lask", "a = [\"😀\", nope]\n");
    let starts: Vec<_> = found.iter().map(|d| at(d, "range start")).collect();
    assert_eq!(starts, [Some(&pos(0, 11))]);
    assert_eq!(server.edit(11, 15, "\"x\""), []);
}

#[test]
fn formats_a_document_and_edits_nothing_in_a_formatted_one() {
    let options = r#","options":{"tabSize":2,"insertSpaces":true}"#;
    let mut server = Server::initialized();
    server.open("main.lask", "f( ):Number=1\n");
    let answer = server.about("main.lask", "formatting", options);
    let edits: Vec<_> = result(&answer).iter().map(|e| e.get("newText")).collect();
    assert_eq!(edits, [Some(&Json::string("f(): Number = 1\n"))]);
    server.open("ok.lask", "f(): Number = 1\n");
    let answer = server.about("ok.lask", "formatting", options);
    assert_eq!(result(&answer), []);
}

#[test]
fn answers_go_to_definition_with_where_the_name_is_declared() {
    let mut server = Server::initialized();
    server.open("main.lask", GREET);
    let answer = server.at("definition", 1, 15);
    let [location] = result(&answer) else {
        panic!("expected one location: {answer}");
    };
    let uri = Json::string(server.uri("main.lask"));
    assert_eq!(location.get("uri"), Some(&uri));
    assert_eq!(at(location, "range start"), Some(&pos(0, 0)));
}

#[test]
fn renames_a_name_and_refuses_a_keyword() {
    let mut server = Server::initialized();
    server.open("main.lask", GREET);
    let uri = server.uri("main.lask");
    let mut rename = |new: &str| {
        let more = format!(r#","position":{},"newName":"{new}""#, pos(1, 15));
        server.about("main.lask", "rename", &more)
    };
    let answer = rename("hello");
    let changes = at(&answer, "result changes").and_then(|c| c.get(&uri));
    let edits = changes.and_then(Json::as_array).unwrap();
    let mut starts: Vec<String> = edits
        .iter()
        .map(|e| at(e, "range start").unwrap().to_string())
        .collect();
    starts.sort();
    assert_eq!(starts, [pos(0, 0).to_string(), pos(1, 14).to_string()]);
    let refused = rename("if");
    assert!(refused.get("error").is_some_and(|e| *e != Json::Null));
}

#[test]
fn shows_inlay_hints_and_none_once_the_editor_turns_them_off() {
    let mut server = Server::initialized();
    let text = "command { \"go\" } on #golang:1.25\nf() = $ go test ./...\n";
    server.open("main.lask", text);
    let whole = format!(r#","range":{{"start":{},"end":{}}}"#, pos(0, 0), pos(2, 0));
    let hints = |server: &mut Server| -> Vec<Json> {
        let answer = server.about("main.lask", "inlayHint", &whole);
        let labels = result(&answer)
            .iter()
            .map(|h| h.get("label").unwrap().clone());
        labels.collect()
    };
    let set = |server: &mut Server, on: bool| {
        let settings = format!(r#"{{"settings":{{"lask":{{"inlayHints":{on}}}}}}}"#);
        server.notify("workspace/didChangeConfiguration", &settings);
    };
    let shown = [Json::string("[#golang:1.25]")];
    assert_eq!(hints(&mut server), shown);
    set(&mut server, false);
    assert_eq!(hints(&mut server), []);
    set(&mut server, true);
    assert_eq!(hints(&mut server), shown);
}

/// An editor that can be asked is, for its settings when they may have
/// changed, and to fetch the hints again once they did (spec 11.13).
#[test]
fn asks_for_settings_and_has_the_hints_fetched_again() {
    let mut server = Server::start();
    server
        .initialize(r#"{"workspace":{"configuration":true,"inlayHint":{"refreshSupport":true}}}"#);
    let calls = |method: &str| {
        let method = Json::string(method);
        move |m: &Json| m.get("method") == Some(&method)
    };
    for (given, refreshes) in [("null", false), (r#"{"inlayHints":false}"#, true)] {
        let asked = server.wait_for(calls("workspace/configuration"));
        let id = asked.get("id").unwrap();
        server.send(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"result":[{given}]}}"#
        ));
        if refreshes {
            server.wait_for(calls("workspace/inlayHint/refresh"));
        } else {
            server.notify("workspace/didChangeConfiguration", r#"{"settings":null}"#);
        }
    }
}

#[test]
fn answers_hover_with_the_type_of_what_is_under_the_cursor() {
    let mut server = Server::initialized();
    server.open("main.lask", GREET);
    let answer = server.at("hover", 1, 15);
    let text = at(&answer, "result contents").unwrap().to_string();
    assert!(text.contains("String"), "{text}");
}

#[test]
fn completes_the_names_in_scope() {
    let mut server = Server::initialized();
    server.open("main.lask", "greet(): String = \"hi\"\nf(): String = gr\n");
    let answer = server.at("completion", 1, 16);
    let greet = Json::string("greet");
    let mut labels = result(&answer).iter().map(|i| i.get("label"));
    assert!(labels.any(|l| l == Some(&greet)));
}

#[test]
fn offers_the_correction_of_a_misspelt_name_as_a_quick_fix() {
    let mut server = Server::initialized();
    let found = server.open(
        "main.lask",
        "greet(): String = \"hi\"\nf(): String = gret()\n",
    );
    let (start, end) = (pos(1, 14), pos(1, 18));
    let context = Json::object([("diagnostics", Json::Array(found))]);
    let more = format!(r#","range":{{"start":{start},"end":{end}}},"context":{context}"#);
    let answer = server.about("main.lask", "codeAction", &more);
    assert!(answer.to_string().contains("greet"), "{answer}");
}

#[test]
fn answers_semantic_tokens() {
    let mut server = Server::initialized();
    server.open("main.lask", "f(): String = $[#local] echo hi\n");
    let answer = server.about("main.lask", "semanticTokens/full", "");
    let data = at(&answer, "result data").and_then(Json::as_array).unwrap();
    assert!(!data.is_empty());
    assert_eq!(data.len() % 5, 0);
}

#[test]
fn answers_for_a_document_it_was_not_given() {
    let mut server = Server::initialized();
    let more = format!(r#","position":{}"#, pos(0, 0));
    for method in ["hover", "completion"] {
        let answer = server.about("unknown.lask", method, &more);
        assert_eq!(answer.get("error"), None);
    }
}

#[test]
fn answers_a_method_it_does_not_know_and_goes_on() {
    let mut server = Server::initialized();
    let answer = server.request("lask/nonsense", "{}");
    assert_eq!(at(&answer, "error code"), Some(&json("-32601")));
    assert_eq!(server.open("main.lask", "f(): Number = nope\n").len(), 1);
}

#[test]
fn exits_with_0_after_a_shutdown() {
    let mut server = Server::initialized();
    let answer = server.request("shutdown", "null");
    assert_eq!(answer.get("error"), None);
    server.notify("exit", "null");
    assert_eq!(server.exit().code(), Some(0));
}

#[test]
fn exits_with_1_without_a_shutdown() {
    let mut server = Server::initialized();
    server.notify("exit", "null");
    assert_eq!(server.exit().code(), Some(1));
}

#[test]
fn ends_when_the_editor_closes_its_input() {
    let mut server = Server::initialized();
    server.input = None;
    server.exit();
}
