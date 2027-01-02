//! The settings (spec 11.13) and the paths of documents.

use lask_compile::editor::EditorCache;
use lask_lsp::Config;
use lask_lsp::protocol::{file_uri, uri_path};
use lask_syntax::json::Json;
use lask_testing::files::TempDir;

const ON: Config = Config { inlay_hints: true };
const OFF: Config = Config { inlay_hints: false };

fn updated(config: Config, settings: &str) -> Result<Config, String> {
    config.updated(&Json::parse(settings).unwrap())
}

#[test]
fn reads_inlay_hints_and_keeps_a_setting_left_out() {
    assert_eq!(updated(ON, r#"{"inlayHints": false}"#), Ok(OFF));
    assert_eq!(updated(OFF, "{}"), Ok(OFF));
    assert_eq!(updated(ON, "null"), Ok(ON));
}

#[test]
fn rejects_a_setting_of_the_wrong_type() {
    assert!(updated(ON, r#"{"inlayHints": "no"}"#).is_err());
}

#[test]
fn takes_the_scheme_from_the_uri_of_a_document() {
    let path = uri_path("file:///tmp/proj/main.lask");
    assert_eq!(path, "/tmp/proj/main.lask");
}

#[test]
fn resolves_imports_from_the_directory_of_the_document() {
    let dir = TempDir::new();
    dir.write("a.lask", "a = 1\n");
    let path = uri_path(&file_uri(&dir.join("main.lask")));
    let text = "import { a } from \"./a.lask\"\nx = a";
    assert_eq!(EditorCache::default().check(&path, text), []);
}
