//! The project file, the lock file and the cache of dependencies (spec 5,
//! 11.5).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use lask::fetch::{ensure, latest_release};
use lask_check::deps::cache::{cached_path, holds};
use lask_check::deps::file::{ProjectFile, Source};
use lask_check::deps::hash::{hash_bytes, hash_file, hash_tree, symlinks_under};
use lask_check::deps::lock::{LockEntry, LockFile};
use lask_testing::files::TempDir;

fn git(url: &str, rev: &str) -> Source {
    Source::Git {
        url: url.into(),
        rev: rev.into(),
    }
}

mod release {
    use super::*;

    #[test]
    fn is_the_highest_by_number() {
        let tags = ["v1.2.0", "v1.10.0", "v1.9.3", "v0.99.0"];
        assert_eq!(latest_release(tags), Some("v1.10.0"));
    }

    #[test]
    fn may_have_a_v_or_not() {
        assert_eq!(latest_release(["1.4.0", "v1.3.0"]), Some("1.4.0"));
    }

    #[test]
    fn is_no_prerelease_and_no_other_tag() {
        let tags = [
            "v1.0.0",
            "v2.0.0-rc1",
            "nightly",
            "v3",
            "v1.2",
            "v1.2.3.4",
            "release-9.0.0",
        ];
        assert_eq!(latest_release(tags), Some("v1.0.0"));
    }

    #[test]
    fn of_one_version_is_the_same_tag_in_any_order() {
        let found = latest_release(["v1.0.0", "1.0.0"]);
        assert!(found.is_some());
        assert_eq!(found, latest_release(["1.0.0", "v1.0.0"]));
    }

    #[test]
    fn may_not_be_there() {
        assert_eq!(latest_release(["v1.0.0-beta", "latest"]), None);
    }
}

fn parsed(text: &str) -> Result<ProjectFile, String> {
    ProjectFile::parse(text.as_bytes()).map_err(|e| e.message)
}

/// A project file with the one dependency `a`.
fn with_entry(entry: &str) -> Result<ProjectFile, String> {
    parsed(&format!("{{\"dependencies\": {{\"a\": {entry}}}}}"))
}

fn with_dependencies(sources: &[(&str, Source)]) -> ProjectFile {
    let sources = sources.iter().map(|(name, s)| ((*name).into(), s.clone()));
    ProjectFile {
        dependencies: sources.collect(),
        confirm: BTreeMap::new(),
    }
}

#[track_caller]
fn refused(entries: &[&str]) {
    for entry in entries {
        assert!(with_entry(entry).is_err(), "{entry}");
    }
}

#[track_caller]
fn accepted(entries: &[&str]) {
    for entry in entries {
        assert!(with_entry(entry).is_ok(), "{entry}");
    }
}

mod project_file {
    use super::*;

    #[test]
    fn has_git_and_url_entries() {
        let text = r#"{"dependencies": {
            "deploy_kit": {"git": "https://example.com/kit", "rev": "v1.2.0", "hash": "sha256-aa"},
            "notify": {"url": "https://example.com/notify.lask", "hash": "sha256-bb"}}}"#;
        let notify = Source::Url("https://example.com/notify.lask".into());
        let expected = with_dependencies(&[
            ("deploy_kit", git("https://example.com/kit", "v1.2.0")),
            ("notify", notify),
        ]);
        assert_eq!(parsed(text), Ok(expected));
    }

    fn of_url() -> ProjectFile {
        with_dependencies(&[("a", Source::Url("https://x/a.lask".into()))])
    }

    /// The hash that pins it is in the lock.
    #[test]
    fn needs_no_hash() {
        assert_eq!(with_entry(r#"{"url": "https://x/a.lask"}"#), Ok(of_url()));
    }

    #[test]
    fn may_have_the_hash_of_an_older_one() {
        let entry = r#"{"url": "https://x/a.lask", "hash": "sha256-aa"}"#;
        assert_eq!(with_entry(entry), Ok(of_url()));
    }

    #[test]
    fn needs_a_rev_with_git() {
        refused(&[r#"{"git": "https://x/r", "hash": "sha256-aa"}"#]);
    }

    #[test]
    fn has_no_rev_with_a_url() {
        refused(&[r#"{"url": "https://x/a.lask", "rev": "v1", "hash": "sha256-aa"}"#]);
    }

    #[test]
    fn has_not_both_sources_in_an_entry() {
        refused(&[
            r#"{"git": "https://x/r", "rev": "v1", "url": "https://x/a.lask", "hash": "sha256-aa"}"#,
        ]);
    }

    #[test]
    fn has_a_source_in_an_entry() {
        refused(&[r#"{"hash": "sha256-aa"}"#]);
    }

    #[test]
    fn has_no_unknown_key_in_an_entry() {
        refused(&[r#"{"url": "https://x/a.lask", "hash": "sha256-aa", "token": "s"}"#]);
    }

    #[test]
    fn names_a_dependency_by_an_identifier() {
        let entry = r#"{"url": "https://x/a.lask", "hash": "sha256-aa"}"#;
        let text = format!(r#"{{"dependencies": {{"Bad-Name": {entry}}}}}"#);
        assert!(parsed(&text).is_err());
    }

    #[test]
    fn reads_back_as_it_was_written() {
        let notify = Source::Url("https://example.com/notify.lask".into());
        let file = with_dependencies(&[
            ("kit", git("https://example.com/kit", "abc123")),
            ("notify", notify),
        ]);
        assert_eq!(parsed(&file.render()), Ok(file));
    }

    #[test]
    fn a_url_of_a_module_is_a_single_file() {
        assert!(Source::Url("https://x/notify.lask".into()).is_single_file());
        assert!(!Source::Url("https://x/kit.tar.gz".into()).is_single_file());
        assert!(!git("https://x/r", "v1").is_single_file());
    }
}

/// What is handed to `git` and `curl`.
mod sources {
    use super::*;

    #[test]
    fn are_no_options() {
        refused(&[
            r#"{"git": "--upload-pack=touch pwned", "rev": "v1"}"#,
            r#"{"git": "https://x/r", "rev": "--orphan=x"}"#,
            r#"{"url": "-Kconfig"}"#,
        ]);
    }

    #[test]
    fn have_no_spaces_and_control_characters() {
        refused(&[
            r#"{"git": "https://x/r --upload-pack=x", "rev": "v1"}"#,
            r#"{"git": "https://x/r", "rev": "v1\n"}"#,
        ]);
    }

    #[test]
    fn have_urls_of_three_schemes() {
        accepted(&[
            r#"{"url": "https://x/a.lask"}"#,
            r#"{"url": "http://x/a.lask"}"#,
            r#"{"url": "file:///srv/a.lask"}"#,
        ]);
        refused(&[r#"{"url": "ftp://x/a.lask"}"#, r#"{"url": "x/a.lask"}"#]);
    }

    #[test]
    fn have_repositories_of_every_form_git_takes() {
        accepted(&[
            r#"{"git": "git@github.com:example/kit.git", "rev": "v1"}"#,
            r#"{"git": "file:///srv/kit", "rev": "v1"}"#,
        ]);
    }

    /// Not even one that reaches the fetch without having been checked.
    #[test]
    fn run_nothing_that_a_url_names() {
        let dir = TempDir::new();
        let marker = dir.join("pwned");
        let url = format!("--upload-pack=touch {marker}; false");
        let source = git(&url, "v1");
        let locked = LockEntry {
            git: Some(url.as_str().into()),
            url: None,
            requested: Some("v1".into()),
            rev: Some("a".repeat(40).into()),
            hash: format!("sha256-{}", "0".repeat(64)).into(),
        };
        // Without a lock it is cloned, and with one that has the commit it
        // is listed first.
        assert!(ensure(&dir.join("cache"), None, "a", &source).is_err());
        assert!(ensure(&dir.join("cache"), Some(&locked), "a", &source).is_err());
        assert!(!Path::new(&marker).exists());
    }
}

mod lock {
    use super::*;

    fn is_read(fields: &str) -> bool {
        let text = format!(r#"{{"lock_version": 1, "modules": {{"a": {{{fields}}}}}}}"#);
        LockFile::parse(text.as_bytes()).is_ok()
    }

    fn with_hash(fields: &str) -> String {
        format!(r#""hash": "sha256-{}", {fields}"#, "c".repeat(64))
    }

    #[test]
    fn has_a_sha256_hash_and_a_whole_commit() {
        let commit = format!(r#""rev": "{}""#, "b".repeat(40));
        assert!(is_read(&with_hash(&commit)));
    }

    #[test]
    fn has_no_other_hash() {
        for hash in ["..", "sha256-../../x", "sha256-abc"] {
            assert!(!is_read(&format!(r#""hash": "{hash}""#)), "{hash}");
        }
    }

    #[test]
    fn has_no_other_rev() {
        assert!(!is_read(&with_hash(r#""rev": "--orphan=x""#)));
        assert!(!is_read(&with_hash(r#""rev": "v1.2.0""#)));
    }
}

/// `confirm` of the project file.
mod confirm {
    use super::*;
    use lask_syntax::json::Json;
    use lask_syntax::span::Pos;

    #[test]
    fn has_when_and_phrase_and_needs_no_dependencies() {
        let text = r#"{"confirm": {
            "deploy": {"when": {"env": ["prod", "production"]}},
            "reset_db": {"phrase": "reset #{db}"},
            "destroy": {}}}"#;
        let confirm = parsed(text).unwrap().confirm;
        let values = ["prod", "production"].map(|v| Json::String(v.into()));
        assert_eq!(confirm["deploy"].when, [("env".into(), values.to_vec())]);
        assert_eq!(confirm["reset_db"].phrase.as_deref(), Some("reset #{db}"));
        assert_eq!(confirm["destroy"].when, []);
    }

    #[test]
    fn knows_where_its_keys_are() {
        let file = parsed("{\n  \"confirm\": {\n    \"destroy\": {}\n  }\n}").unwrap();
        assert_eq!(file.confirm["destroy"].at, Some(Pos::new(3, 5)));
    }

    #[test]
    fn misspelt_is_not_ignored() {
        assert!(parsed(r#"{"confrim": {"destroy": {}}}"#).is_err());
    }

    #[test]
    fn has_no_unknown_key_and_no_malformed_value() {
        for confirm in [
            r#"{"destroy": {"prase": "x"}}"#,
            r#"{"deploy": {"when": {"env": "prod"}}}"#,
            r#"{"deploy": {"when": {"env": []}}}"#,
            r#"{"destroy": {"phrase": " "}}"#,
            "[]",
        ] {
            let text = format!(r#"{{"confirm": {confirm}}}"#);
            assert!(parsed(&text).is_err(), "{confirm}");
        }
    }

    #[test]
    fn is_kept_when_a_dependency_is_added() {
        let text = r#"{"dependencies": {}, "confirm": {"deploy": {"when": {"env": ["prod"]}, "phrase": "go"}}}"#;
        let mut file = parsed(text).unwrap();
        file.dependencies
            .insert("kit".into(), git("https://x/kit", "v1"));
        let mut back = parsed(&file.render()).unwrap();
        // Where it is written is another place now.
        for rules in [&mut file.confirm, &mut back.confirm] {
            rules.values_mut().for_each(|rule| rule.at = None);
        }
        assert_eq!(back, file);
    }
}

/// The hash of a tree with these files.
fn tree_of(files: &[(&str, &str)]) -> Arc<str> {
    let dir = TempDir::new();
    for (path, content) in files {
        dir.write(path, content);
    }
    hash_tree(dir.path()).unwrap()
}

mod hash {
    use super::*;

    #[test]
    fn of_bytes_is_sha256_in_hexadecimal() {
        let hash = hash_bytes(b"hello");
        assert!(hash.starts_with("sha256-"));
        assert_eq!(hash.len(), 7 + 64);
    }

    #[test]
    fn of_a_file_is_that_of_its_bytes() {
        let dir = TempDir::new();
        let file = dir.write("a.lask", "a = 1\n");
        let hash = || hash_file(Path::new(&file)).unwrap();
        assert_eq!(hash(), hash());
        assert_eq!(hash(), hash_bytes(b"a = 1\n"));
    }

    #[test]
    fn of_a_tree_does_not_depend_on_the_order_it_was_written_in() {
        let (a, b, c) = (
            ("a.lask", "a = 1\n"),
            ("b.lask", "b = 2\n"),
            ("sub/c.lask", "c = 3\n"),
        );
        assert_eq!(tree_of(&[b, a, c]), tree_of(&[c, a, b]));
    }

    #[test]
    fn changes_with_the_content_and_with_the_paths() {
        let base = tree_of(&[("a.lask", "a = 1\n")]);
        assert_ne!(base, tree_of(&[("a.lask", "a = 2\n")]));
        assert_ne!(base, tree_of(&[("b.lask", "a = 1\n")]));
    }

    #[test]
    fn leaves_out_git() {
        let head = (".git/HEAD", "ref: refs/heads/main\n");
        let main = ("a.lask", "a = 1\n");
        assert_eq!(tree_of(&[main]), tree_of(&[main, head]));
    }

    #[test]
    fn covers_where_a_link_points_and_not_what_is_there() {
        let outside = TempDir::new();
        let with_link = || {
            let dir = TempDir::new();
            dir.write("a.lask", "a = 1\n");
            symlink(outside.join("secret"), dir.join("link.lask")).unwrap();
            dir
        };
        outside.write("secret", "one\n");
        let first = hash_tree(with_link().path()).unwrap();
        outside.write("secret", "two\n");
        assert_eq!(hash_tree(with_link().path()).unwrap(), first);
        assert_ne!(tree_of(&[("a.lask", "a = 1\n")]), first);
        let links = symlinks_under(with_link().path()).unwrap();
        assert_eq!(links, ["link.lask"]);
    }
}

mod cache {
    use super::*;

    #[test]
    fn holds_what_has_the_hash_and_nothing_else() {
        let dir = TempDir::new();
        let cache = dir.join(".");
        let hash = tree_of(&[("main.lask", "a = 1\n")]);
        let entry = cached_path(&cache, &hash, false);
        fs::create_dir_all(&entry).unwrap();
        let main = Path::new(&entry).join("main.lask");
        fs::write(&main, "a = 1\n").unwrap();
        assert!(holds(&entry, &hash, false));
        fs::write(&main, "a = 2\n").unwrap();
        assert!(!holds(&entry, &hash, false));
        let missing = format!("sha256-{}", "0".repeat(64));
        assert!(!holds(&cached_path(&cache, &missing, false), &hash, false));
    }

    #[test]
    fn holds_no_link() {
        let dir = TempDir::new();
        let real = dir.write("real.lask", "a = 1\n");
        let hash = hash_file(Path::new(&real)).unwrap();
        assert!(holds(&real, &hash, true));
        let entry = cached_path(&dir.join("."), &hash, true);
        fs::create_dir_all(Path::new(&entry).parent().unwrap()).unwrap();
        symlink(&real, &entry).unwrap();
        assert!(!holds(&entry, &hash, true));
    }
}

mod fetch {
    use super::*;

    /// A repository with a module, tagged `v1`. Its source.
    fn repository(dir: &TempDir) -> Source {
        dir.write("kit/main.lask", "hello() = 1\n");
        let repository = dir.join("kit");
        let author = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let commit = ["commit", "--quiet", "-m", "init"];
        let run = |args: &[&str]| {
            let git = Command::new("git")
                .args(["-C", &repository])
                .args(args)
                .status();
            assert!(git.unwrap().success(), "{args:?}");
        };
        run(&["init", "--quiet"]);
        run(&["add", "."]);
        run(&[&author[..], &commit[..]].concat());
        run(&["tag", "v1"]);
        git(&format!("file://{repository}"), "v1")
    }

    #[test]
    fn replaces_what_is_in_the_cache_and_has_another_hash() {
        let dir = TempDir::new();
        let source = repository(&dir);
        let cache = dir.join("cache");
        let first = ensure(&cache, None, "kit", &source).unwrap();
        let main = cached_path(&cache, &first.hash, false) + "/main.lask";
        fs::write(&main, "hello() = 666\n").unwrap();
        let locked = LockEntry {
            git: Some(format!("file://{}", dir.join("kit")).into()),
            url: None,
            requested: Some("v1".into()),
            rev: first.rev.clone(),
            hash: first.hash.clone(),
        };
        let again = ensure(&cache, Some(&locked), "kit", &source);
        assert_eq!(again, Ok(first));
        assert_eq!(fs::read_to_string(&main).unwrap(), "hello() = 1\n");
    }

    #[test]
    fn refuses_a_source_with_a_symbolic_link() {
        let dir = TempDir::new();
        fs::create_dir(dir.join("kit")).unwrap();
        symlink("/etc/hosts", dir.join("kit/hosts.lask")).unwrap();
        let source = repository(&dir);
        let refused = ensure(&dir.join("cache"), None, "kit", &source).unwrap_err();
        assert!(
            refused.message.contains("symbolic links"),
            "{}",
            refused.message
        );
    }
}
