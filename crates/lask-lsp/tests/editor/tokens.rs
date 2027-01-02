//! Semantic tokens and inlay hints.

use lask_lsp::document::Document;
use lask_lsp::hints::inlay_hints;
use lask_lsp::tokens::{SemanticToken, TokenKind, lexical_tokens, semantic_tokens};

use crate::{ask, range};

/// A line, a start, a length and a kind, as in the protocol.
type Token = (u32, u32, u32, TokenKind);

fn plain(tokens: Vec<SemanticToken>) -> Vec<Token> {
    let plain = |t: SemanticToken| (t.line, t.start, t.length, t.kind);
    tokens.into_iter().map(plain).collect()
}

fn tokens(text: &str) -> Vec<Token> {
    plain(lexical_tokens(&Document::new("test.lask", text)).unwrap())
}

/// With what the elaboration adds.
fn all_tokens(text: &str) -> Vec<Token> {
    plain(ask("test.lask", text, semantic_tokens).unwrap())
}

#[track_caller]
fn has(text: &str, line: u32, start: u32, length: u32, kind: TokenKind) {
    let found = tokens(text);
    let token = (line, start, length, kind);
    assert!(found.contains(&token), "no {token:?} in {found:?}");
}

/// The position, the length and the text of each inlay hint.
fn hints(text: &str) -> Vec<(u32, u32, String)> {
    let found = ask("test.lask", text, |c, d| {
        inlay_hints(c, d, range(0, 0, 1000, 0))
    });
    let found = found.into_iter();
    found
        .map(|h| (h.position.line, h.position.character, h.label))
        .collect()
}

mod comments {
    use super::*;

    #[test]
    fn are_tokens_as_line_comments() {
        has("// hi\na = 1", 0, 0, 5, TokenKind::Comment);
    }

    #[test]
    fn count_the_start_and_length_of_a_token_in_utf_16_units() {
        has("a = '😀' + n\n", 0, 4, 4, TokenKind::String);
        has("a = '😀' + n\n", 0, 9, 1, TokenKind::Operator);
        has("a = '字\t' + n\n", 0, 9, 1, TokenKind::Operator);
    }

    #[test]
    fn are_tokens_for_each_line_of_a_block() {
        let text = "/* a\nb */\nx = 1";
        has(text, 0, 0, 4, TokenKind::Comment);
        has(text, 1, 0, 4, TokenKind::Comment);
    }

    #[test]
    fn leave_the_code_around_them_as_it_is() {
        let text = "a = 1 // trailing";
        has(text, 0, 0, 1, TokenKind::Variable);
        has(text, 0, 6, 11, TokenKind::Comment);
    }
}

mod interpolation {
    use super::*;

    const TEXT: &str = "s = \"Hi, #{name}!\"";

    #[test]
    fn has_the_tokens_of_its_expression() {
        has(TEXT, 0, 11, 4, TokenKind::Variable);
    }

    #[test]
    fn leaves_the_string_around_it() {
        let found = tokens(TEXT);
        let string = |t: &&Token| t.3 == TokenKind::String;
        assert!(found.iter().filter(string).any(|t| (t.0, t.1) == (0, 4)));
        assert!(found.iter().filter(string).any(|t| t.1 > 11));
    }

    #[test]
    fn has_the_tokens_of_nested_expressions() {
        has("s = \"v=#{x + 1}\"", 0, 11, 1, TokenKind::Operator);
    }
}

mod commands {
    use super::*;

    #[test]
    fn mark_their_dollar_as_a_function() {
        has("f() = $ echo hi", 0, 6, 1, TokenKind::Function);
    }

    #[test]
    fn mark_a_stream_selector_with_it() {
        has("f() = $* ls", 0, 6, 2, TokenKind::Function);
        has("f() = $2 ls", 0, 6, 2, TokenKind::Function);
    }

    #[test]
    fn show_their_text_as_a_string() {
        let found = tokens("f() = $ echo hi");
        assert!(found.iter().any(|t| t.1 > 6 && t.3 == TokenKind::String));
    }

    #[test]
    fn have_the_tokens_of_an_interpolation() {
        has("f() = $ echo #{msg}", 0, 15, 3, TokenKind::Variable);
    }

    #[test]
    fn have_the_tokens_of_their_environment() {
        has("f() = $[#alpine:3.20] ls", 0, 8, 12, TokenKind::Macro);
    }

    #[test]
    fn leave_the_brackets_of_the_environment_out_of_the_string() {
        let text = "f() = $[#local] ls";
        let found = tokens(text);
        assert!(!found.contains(&(0, 7, 1, TokenKind::String)));
        assert!(found.iter().all(|t| t.1 > 14 || t.1 + t.2 <= 14));
        has(text, 0, 15, 3, TokenKind::String);
    }

    #[test]
    fn close_the_environment_at_its_own_bracket_and_not_at_a_list_in_it() {
        let text = "f() = $[e(x = [])] ls";
        assert!(tokens(text).iter().all(|t| t.1 > 17 || t.1 + t.2 <= 17));
        has(text, 0, 18, 3, TokenKind::String);
    }

    #[test]
    fn leave_their_braces_out_of_the_string() {
        let text = "f() = $[#local] { ls }";
        let found = tokens(text);
        assert!(found.iter().all(|t| t.1 + t.2 <= 16 || t.1 > 16));
        assert!(found.iter().all(|t| t.1 + t.2 <= 21));
        has(text, 0, 17, 4, TokenKind::String);
    }

    #[test]
    fn leave_the_braces_of_several_lines_out_of_the_string() {
        let found = tokens("f() = ${\n  ls\n}");
        let covers_open = |t: &Token| t.0 == 0 && t.1 <= 7 && 7 < t.1 + t.2;
        assert!(!found.iter().any(covers_open));
        assert!(!found.iter().any(|t| (t.0, t.1) == (2, 0)));
    }
}

mod command_words {
    use super::*;

    const TEXT: &str = "command { \"go\" } on #golang:1.25\nf() = $ go test ./...\n";

    #[test]
    fn are_references_where_they_give_the_environment() {
        assert!(all_tokens(TEXT).contains(&(1, 8, 2, TokenKind::Function)));
    }

    #[test]
    fn leave_the_rest_of_the_command_as_a_string() {
        let rest = |t: &Token| t.0 == 1 && t.1 >= 10 && t.3 == TokenKind::String;
        assert!(all_tokens(TEXT).iter().any(rest));
    }

    #[test]
    fn are_not_marked_where_no_word_gives_the_environment() {
        let found = all_tokens("f() = $[#local] go test\n");
        let marked = |t: &&Token| t.0 == 0 && t.1 > 15 && t.3 == TokenKind::Function;
        assert_eq!(found.iter().find(marked), None);
    }
}

mod inlay {
    use super::*;

    #[test]
    fn shows_the_environment_that_dispatch_finds_as_the_source_would() {
        let text = "command { \"go\" } on #golang:1.25\nf() = $ go test ./...\n";
        assert_eq!(hints(text), [(1, 7, "[#golang:1.25]".into())]);
    }

    #[test]
    fn stands_after_a_stream_selector() {
        let text = "command { \"go\" } on #golang:1.25\nf() = $* go test\n";
        assert_eq!(hints(text), [(1, 8, "[#golang:1.25]".into())]);
    }

    #[test]
    fn is_not_shown_where_the_command_has_an_environment() {
        assert_eq!(hints("f() = $[#local] ls\n"), []);
        assert_eq!(hints("e = #golang:1.25\nf() = $[e] go test\n"), []);
        let text = "es: Map<String, Environment> = {\"a\": #local}\nf(k: String) = $[es[k]] ls\n";
        assert_eq!(hints(text), []);
    }

    #[test]
    fn stands_at_the_dollar_of_a_command_of_several_lines() {
        let text = "command { \"npm\" } on #node:20\n\
                    f(u: String) = $ cd web && npm ci && \\\n  \
                    VITE_API_URL=\"#{u}\" \\\n  \
                    npm run build\n";
        assert_eq!(hints(text), [(1, 16, "[#node:20]".into())]);
    }
}

#[test]
fn keywords_types_and_numbers_have_their_kinds() {
    let text = "add(x: Number): Number = x + 1";
    has(text, 0, 7, 6, TokenKind::Type);
    has(text, 0, 29, 1, TokenKind::Number);
}

mod visibility {
    use super::*;

    #[test]
    fn internal_is_a_keyword() {
        has("internal x = 1", 0, 0, 8, TokenKind::Keyword);
    }

    #[test]
    fn export_is_a_keyword() {
        has("export f() = 1", 0, 0, 6, TokenKind::Keyword);
    }

    #[test]
    fn export_from_is_a_keyword() {
        has(
            "export { a } from \"./lib.lask\"",
            0,
            0,
            6,
            TokenKind::Keyword,
        );
    }

    #[test]
    fn a_marker_after_another_declaration_is_a_keyword() {
        has("a = 1\ninternal b = 2", 1, 0, 8, TokenKind::Keyword);
    }
}

/// `on` is a keyword after the braces of a command declaration (spec 5),
/// and an identifier anywhere else.
mod on {
    use super::*;

    #[test]
    fn is_a_keyword_in_a_command_declaration() {
        let text = "command { \"go\" } on #golang:1.25";
        has(text, 0, 17, 2, TokenKind::Keyword);
    }

    #[test]
    fn is_one_after_several_words_and_in_an_exported_declaration() {
        let text = "command { \"go\", \"gofmt\" } on e";
        has(text, 0, 26, 2, TokenKind::Keyword);
        has(
            "export command { \"go\" } on e",
            0,
            24,
            2,
            TokenKind::Keyword,
        );
    }

    #[test]
    fn is_an_identifier_elsewhere() {
        has("on = 1", 0, 0, 2, TokenKind::Variable);
        has("f(on: Number) = on", 0, 16, 2, TokenKind::Variable);
    }

    #[test]
    fn leaves_command_a_keyword_in_an_import() {
        let text = "import command { \"go\" } from \"./tools.lask\"";
        has(text, 0, 7, 7, TokenKind::Keyword);
    }
}

/// `within` is a keyword before an access constraint (spec 3.3), and an
/// identifier anywhere else.
mod within {
    use super::*;

    #[test]
    fn is_a_keyword_for_a_module_and_for_a_function() {
        has("within { volumes: false }", 0, 0, 6, TokenKind::Keyword);
        let text = "f(): String within { outbound: false } = \"x\"";
        has(text, 0, 12, 6, TokenKind::Keyword);
    }

    #[test]
    fn is_one_before_a_name_as_access_is_before_the_name_it_declares() {
        has("within Offline", 0, 0, 6, TokenKind::Keyword);
        has("f() within m.Offline = 1", 0, 4, 6, TokenKind::Keyword);
        let text = "access Offline = { runs: false }";
        has(text, 0, 0, 6, TokenKind::Keyword);
        has("access = 1", 0, 0, 6, TokenKind::Variable);
    }

    #[test]
    fn is_an_identifier_elsewhere() {
        has("within = 1", 0, 0, 6, TokenKind::Variable);
        has("f(within: Number) = within", 0, 20, 6, TokenKind::Variable);
    }
}

/// `where` is a keyword after the type of an annotation or of an alias
/// (spec 3.3), and an identifier anywhere else.
mod refinement {
    use super::*;

    const KEYWORD: TokenKind = TokenKind::Keyword;

    #[test]
    fn is_a_keyword_after_the_type_of_an_alias_and_of_an_annotation() {
        has("type Port = Number where it >= 1", 0, 19, 5, KEYWORD);
        has("f(p: Number where it > 0): Number = p", 0, 12, 5, KEYWORD);
        let text = "f(p: Number): String where length(it) > 0 = \"x\"";
        has(text, 0, 21, 5, KEYWORD);
        has("type P = m.Port where it > 1", 0, 16, 5, KEYWORD);
    }

    #[test]
    fn is_one_after_a_type_with_arguments() {
        has(
            "type A = Array<Number> where size(it) > 0",
            0,
            23,
            5,
            KEYWORD,
        );
        let text = "type A = Array<Array<Number>> where size(it) > 0";
        has(text, 0, 30, 5, KEYWORD);
    }

    #[test]
    fn is_an_identifier_elsewhere() {
        let identifier = TokenKind::Variable;
        has("where = 1", 0, 0, 5, identifier);
        has("f(where: Number): Bool = 1 > where", 0, 29, 5, identifier);
        let text = "f(where: Number): Bool = 1 < 2 > where";
        has(text, 0, 33, 5, identifier);
    }

    #[test]
    fn takes_the_marks_of_an_assumed_one_with_it() {
        has("type Port = Number where!! it >= 1", 0, 19, 5, KEYWORD);
        has("type Port = Number where!! it >= 1", 0, 24, 2, KEYWORD);
        has(
            "f(p: Number where !! it > 0): Number = p",
            0,
            18,
            2,
            KEYWORD,
        );
        has("type Port = Number where\n  !! it >= 1", 1, 2, 2, KEYWORD);
    }

    #[test]
    fn is_a_keyword_at_the_start_of_the_line_after_a_type() {
        has("type Port = Number\n  where it >= 1", 1, 2, 5, KEYWORD);
        has("type Port = Number\n  where!! it >= 1", 1, 7, 2, KEYWORD);
    }

    #[test]
    fn is_an_identifier_where_the_line_after_a_type_declares_it() {
        let identifier = TokenKind::Variable;
        has("type N = Number\nwhere = 1", 1, 0, 5, identifier);
        has("type N = Number\nwhere: Number = 1", 1, 0, 5, identifier);
        has("type N = Number\nwhere!! = 1", 1, 0, 5, identifier);
    }
}

#[test]
fn schema_is_a_keyword_in_a_command_declaration() {
    let text = "command { \"go\" } on #golang:1.25 schema s";
    has(text, 0, 33, 6, TokenKind::Keyword);
    let text = "command { \"go\" } on #golang:1.25{memory: \"1g\"} schema s";
    has(text, 0, 47, 6, TokenKind::Keyword);
    has(
        "command { \"go\" } on schema",
        0,
        20,
        6,
        TokenKind::Variable,
    );
    has("schema = 1", 0, 0, 6, TokenKind::Variable);
}
