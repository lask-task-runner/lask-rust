//! Patterns made at random, with what Lask 0.26.0 answers for each: the
//! pattern, the text, the groups, and the text with its matches replaced,
//! or `error`. A newline is written `\N`.

use lask_check::regex::Regex;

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
