//! Regular expressions (spec 15.3): patterns by hand, and ones made at
//! random with what Lask 0.26.0 answers.

use lask_check::regex::Regex;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap()
}

#[track_caller]
fn rejects(pattern: &str) {
    assert!(Regex::new(pattern).is_err(), "{pattern}");
}

// regex_test

#[test]
fn matches_anywhere_in_the_text() {
    assert!(regex("b+").is_match("aabbcc"));
    assert!(regex("^a").is_match("aabbcc"));
    assert!(!regex("^b").is_match("aabbcc"));
}

// regex_full_test

#[test]
fn matches_only_the_whole_text() {
    assert!(regex("[a-z]+").is_full_match("abc"));
    assert!(!regex("[a-z]+").is_full_match("abc1"));
    assert!(!regex("[a-z]+").is_full_match("1abc"));
    assert!(!regex("b").is_full_match("abc"));
}

#[test]
fn does_not_take_one_line_for_the_whole() {
    assert!(!regex("^[0-9]+$").is_full_match("12\nx"));
    assert!(!regex("^[0-9]+$").is_full_match("x\n12"));
    assert!(!regex(".*").is_full_match("a\nb"));
}

#[test]
fn tries_every_alternative_not_the_first_that_matches() {
    assert!(regex("a|ab").is_full_match("ab"));
    assert!(regex("^alpha|beta|rc-[0-9]+$").is_full_match("rc-12"));
}

#[test]
fn matches_the_empty_text_with_a_pattern_that_matches_empty() {
    assert!(regex("a*").is_full_match(""));
    assert!(!regex("a+").is_full_match(""));
}

// regex_match

#[test]
fn returns_the_whole_match_followed_by_each_group() {
    let groups = regex(r"v([0-9]+)\.([0-9]+)").groups("release v1.22.4");
    assert_eq!(groups, ["v1.22", "1", "22"]);
}

#[test]
fn returns_an_empty_array_when_there_is_no_match() {
    assert!(regex("z+").groups("abc").is_empty());
}

// regex_replace

#[test]
fn replaces_every_match() {
    assert_eq!(regex("a").replace_all("banana", "-"), "b-n-n-");
}

#[test]
fn expands_group_references() {
    let pairs = regex("([a-z]+)=([a-z]+)");
    assert_eq!(pairs.replace_all("k=v", "$2=$1"), "v=k");
}

#[test]
fn expands_two_dollars_as_one() {
    assert_eq!(regex("x").replace_all("x", "$$"), "$");
}

#[test]
fn leaves_a_text_with_no_match_alone() {
    assert_eq!(regex("z").replace_all("abc", "-"), "abc");
}

// The escapes that POSIX lacks.

/// The printable and the white ASCII characters a pattern matches.
fn matched(pattern: &str) -> String {
    let regex = regex(pattern);
    let all = ('\t'..='\r').chain(' '..='~');
    all.filter(|c| regex.is_full_match(&c.to_string()))
        .collect()
}

#[test]
fn reads_the_escapes_of_digits_words_and_spaces_as_the_classes_they_stand_for() {
    assert_eq!(matched(r"\d"), matched("[0-9]"));
    assert_eq!(matched(r"\d"), "0123456789");
    assert_eq!(matched(r"\w"), matched("[0-9A-Za-z_]"));
    assert_eq!(matched(r"\s"), matched("[ \t\n\r\x0c\x0b]"));
    assert!(regex(r"\d+").is_full_match("42"));
    assert!(regex(r"a\sb").is_full_match("a b"));
}

#[test]
fn negates_them() {
    assert_eq!(matched(r"\D"), matched("[^0-9]"));
}

#[test]
fn matches_with_them() {
    assert_eq!(regex(r"(\d+)").groups("abc 42"), ["42", "42"]);
    assert!(regex(r"\s").is_match("a b"));
}

#[test]
fn reads_them_inside_a_character_class() {
    assert_eq!(matched(r"[\d_]"), matched("[0-9_]"));
}

#[test]
fn rejects_a_negated_escape_inside_a_character_class() {
    rejects(r"[\D]");
}

#[test]
fn keeps_an_escaped_metacharacter_literal() {
    assert!(regex(r"a\.b").is_full_match("a.b"));
    assert!(!regex(r"a\.b").is_full_match("axb"));
}

#[test]
fn keeps_a_leading_bracket_and_caret_literal_inside_a_class() {
    assert_eq!(matched("[]]"), "]");
    assert!(!matched("[^a]").contains('a'));
    assert!(matched("[^a]").contains('^'));
}

#[test]
fn rejects_malformed_patterns() {
    rejects("[");
    rejects("a\\");
    rejects("(");
}

// Patterns made at random: the pattern, the text, the groups, and the
// text with its matches replaced, or `error`. A newline is written `\N`.

#[test]
fn matches_as_the_reference_does() {
    let read = |t: &str| t.replace("\\N", "\n");
    for line in include_str!("regex_cases.txt").lines() {
        let fields: Vec<String> = line.split('\t').map(read).collect();
        let [pattern, text, expected @ ..] = &fields[..] else {
            panic!("malformed case: {line}");
        };
        let found = match Regex::new(pattern) {
            Err(_) => vec!["error".to_string()],
            Ok(regex) => {
                let mut found = regex.groups(text);
                found.push("|".into());
                found.push(regex.replace_all(text, "<$0,$1,$2>"));
                found
            }
        };
        assert_eq!(found, expected, "{pattern:?} on {text:?}");
    }
}
