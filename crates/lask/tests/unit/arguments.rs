//! Properties of how the arguments of a function are read from a command
//! line (spec 11.2).

use std::collections::BTreeMap;

use lask::codec::{Argument, Decode, decode, split};
use lask_check::elaborate::StaticParams;
use lask_compile::facts::Static;
use lask_eval::json::{read_json, to_json};
use lask_syntax::number::Number;
use lask_syntax::text::snake_to_kebab;
use lask_syntax::token::Name;
use lask_testing::random::{Gen, check};

fn text(g: &mut Gen, of: &str) -> String {
    let of: Vec<char> = of.chars().collect();
    g.list(|g| *g.pick(&of)).into_iter().collect()
}

/// A value that is data, as JSON can hold it.
fn data(g: &mut Gen, n: usize) -> Static {
    let weights: &[usize] = if n == 0 {
        &[2, 2, 1, 1]
    } else {
        &[2, 2, 1, 1, 1, 1]
    };
    match g.weighted(weights) {
        0 => Static::Number(Number::new(g.int(-100_000, 100_000), g.int(-6, 6))),
        1 => Static::Text(text(g, "ab \"\\\n\t\u{1}éß字👍").into()),
        2 => Static::Bool(g.bool()),
        3 => Static::Null,
        4 => Static::Array(g.many(0, 4, |g| data(g, n / 2))),
        _ => {
            let fields = g.many(0, 4, |g| (text(g, "aZ_-.é字 ").into(), data(g, n / 2)));
            let fields: BTreeMap<Name, Static> = fields.into_iter().collect();
            Static::Record(fields.into_iter().collect())
        }
    }
}

fn read(mode: Decode, raw: &str) -> Option<Static> {
    Static::of(&decode(mode, raw).unwrap())
}

#[test]
fn a_text_argument_is_kept_as_it_is() {
    check(|g| {
        let raw = g.text();
        let kept = Static::Text(raw.as_str().into());
        assert_eq!(read(Decode::Text, &raw), Some(kept));
    });
}

#[test]
fn a_json_argument_is_the_value_it_was_written_from() {
    check(|g| {
        let value = data(g, g.size.min(6));
        let raw = to_json(&value.value()).to_string();
        assert_eq!(read(Decode::Json, &raw), Some(value));
    });
}

#[test]
fn an_argument_that_is_not_json_is_text_in_auto_mode() {
    check(|g| {
        let mut raw = g.text();
        while read_json(&raw).is_ok() {
            raw.push('x');
        }
        let kept = Static::Text(raw.as_str().into());
        assert_eq!(read(Decode::Auto, &raw), Some(kept));
    });
}

fn arguments(words: &[String]) -> Result<Vec<Argument>, String> {
    split(&StaticParams::default(), words)
}

#[test]
fn a_keyword_has_its_value_in_the_next_word_or_after_an_equals_sign() {
    check(|g| {
        let first: Vec<char> = ('a'..='z').collect();
        let rest: Vec<char> = "abcxyz_".chars().collect();
        let mut name = g.pick(&first).to_string();
        name.extend(g.many(0, 8, |g| *g.pick(&rest)));
        // No name of the command line ends in a dash.
        let name = name.trim_end_matches('_');
        let value = text(g, "ab =-.,é字 ");
        let value = value.trim_start_matches('-');
        let option = format!("--{}", snake_to_kebab(name));
        let expected = Ok(vec![Argument::Keyword(name.into(), value.into())]);
        assert_eq!(arguments(&[option.clone(), value.into()]), expected);
        assert_eq!(arguments(&[format!("{option}={value}")]), expected);
    });
}

#[test]
fn a_negative_number_is_positional() {
    check(|g| {
        let number = format!("-{}", g.int(1, 1000));
        let expected = vec![Argument::Positional(number.clone())];
        assert_eq!(arguments(&[number]), Ok(expected));
    });
}
