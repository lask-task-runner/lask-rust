//! The masking of secrets (spec 12.8).

use lask_eval::secrets::Secrets;
use lask_eval::value::{Failure, Value};
use lask_syntax::code::ErrorCode;
use lask_syntax::number::Number;
use lask_testing::random::{Gen, check};

/// The secrets of a run in which these were marked.
fn registered<S: AsRef<str>>(values: &[S]) -> Secrets {
    let secrets = Secrets::default();
    for value in values {
        secrets.register(value.as_ref());
    }
    secrets
}

#[track_caller]
fn masks(secret: &str, text: &str, masked: &str) {
    assert_eq!(registered(&[secret]).mask(text), masked);
}

/// Left alone by a run without any secret.
#[track_caller]
fn plain(text: &str) {
    assert_eq!(Secrets::default().mask(text), text);
}

// What is found.

#[test]
fn leaves_text_alone_when_nothing_is_registered() {
    plain("terraform apply -var aws_secret_access_key=abcd1234");
}

#[test]
fn masks_every_occurrence_of_a_value() {
    let text = "key=abcd1234 again=abcd1234";
    masks("abcd1234", text, "key=*** again=***");
}

#[test]
fn masks_a_value_inside_a_larger_command_string() {
    masks(
        "d4k2GgGmiPQ6MLehdouDTPcMI+Ka0P9mtjcetOP/",
        r#"AWS_SECRET_ACCESS_KEY="d4k2GgGmiPQ6MLehdouDTPcMI+Ka0P9mtjcetOP/" aws s3 sync"#,
        r#"AWS_SECRET_ACCESS_KEY="***" aws s3 sync"#,
    );
}

#[test]
fn registers_short_values_too() {
    masks("42", "num=42", "num=***");
}

#[test]
fn masks_a_short_value_only_where_it_stands_as_a_word_of_its_own() {
    masks(
        "x",
        "$ echo x nonexistent example x-ray xx",
        "$ echo *** nonexistent example ***-ray xx",
    );
}

#[test]
fn masks_a_short_number_as_a_value_not_inside_a_longer_one() {
    let text = "num=42 port=8042 v42";
    masks("42", text, "num=*** port=8042 v42");
}

/// `$ echo #{tok}` would log `$ echo 'ab'\''c123'` in the clear: quoting
/// rewrites the `'`, so the value is no part of it.
#[test]
fn masks_a_value_holding_a_quote_as_shell_quote_writes_it() {
    masks("ab'c12345", r"$ echo 'ab'\''c12345'", "$ echo '***'");
    masks("ab'c12345", "ab'c12345", "***");
}

#[test]
fn masks_a_value_as_a_hole_inside_double_quotes_escapes_it() {
    masks(
        r#"p$ss"word1"#,
        r#"$ echo "token=p\$ss\"word1""#,
        r#"$ echo "token=***""#,
    );
}

#[test]
fn masks_a_value_of_8_characters_or_more_wherever_it_appears() {
    masks("hunter22", "pw=xhunter22x", "pw=x***x");
}

#[test]
fn does_not_register_the_empty_string() {
    masks("", "anything at all", "anything at all");
}

#[test]
fn matches_the_longest_value_first() {
    let secrets = registered(&["secret", "secret-plus-more"]);
    let masked = secrets.mask("prefix secret-plus-more suffix");
    assert_eq!(masked, "prefix *** suffix");
}

#[test]
fn leaves_alone_a_short_value_that_is_not_registered() {
    plain("us-west-1");
}

#[test]
fn reflects_what_is_registered_after_an_earlier_call() {
    let secrets = Secrets::default();
    assert_eq!(secrets.mask("value=late-secret"), "value=late-secret");
    secrets.register("late-secret");
    assert_eq!(secrets.mask("value=late-secret"), "value=***");
}

#[test]
fn keeps_one_runs_secrets_out_of_another() {
    let (one, other) = (registered(&["run-one-secret"]), Secrets::default());
    let text = "value=run-one-secret";
    assert_eq!(other.mask(text), text);
    assert_eq!(one.mask(text), "value=***");
}

// Secrets of several lines.

const PEM: &str = "-----BEGIN PRIVATE KEY-----\n\
    MIIEvQIBADANBgkqhkiG9w0BAQEFAASC\r\n\
    q1w2e3\n\
    -----END PRIVATE KEY-----\n";

#[test]
fn masks_each_line_of_the_value() {
    masks(PEM, "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC", "***");
    masks(PEM, "-----BEGIN PRIVATE KEY-----", "***");
}

#[test]
fn still_masks_the_whole_value_where_it_appears_whole() {
    masks(PEM, &format!("key={PEM}"), "key=***");
}

#[test]
fn does_not_register_a_short_line_on_its_own() {
    masks(PEM, "q1w2e3", "q1w2e3");
}

#[test]
fn keeps_a_secret_of_one_line_whole_however_short() {
    masks("q1w2", "q1w2", "***");
}

// Values and failures.

/// A value with a text in an array, as a key of a map and under it.
fn holding(in_array: &str, key: &str, under: &str) -> Value {
    Value::record([
        ("k", Value::strings([in_array])),
        ("m", Value::string_map([(key, under.into())])),
    ])
}

#[test]
fn masks_every_string_a_value_holds_map_keys_included() {
    let secrets = registered(&["tok-123"]);
    let masked = secrets.mask_value(&holding("a tok-123", "tok-123", "b"));
    assert_eq!(masked, holding("a ***", "***", "b"));
}

#[test]
fn masks_a_failures_error_and_frames_keeping_its_code() {
    let failure = |message: &str, frame: &str| {
        let code = Some(ErrorCode::RuntimeCommandNonzero);
        let mut failure = Failure::new(code, Value::error(Number::new(1, 0), message));
        failure.push_frame(frame.into());
        failure
    };
    let secrets = registered(&["tok-123"]);
    let masked = secrets.mask_failure(&failure("denied for tok-123\n", "deploy tok-123"));
    assert_eq!(masked, failure("denied for ***\n", "deploy ***"));
}

// Laws over random secrets and text.

/// A secret long enough to be masked wherever it appears, of the
/// characters credentials are made of and some that quoting touches.
fn secret(g: &mut Gen) -> String {
    let characters: Vec<char> = "abcdef0123+/=_-'\"\\$ ".chars().collect();
    g.many(8, 24, |g| *g.pick(&characters))
        .into_iter()
        .collect()
}

fn secrets(g: &mut Gen) -> Vec<String> {
    g.many(1, 3, secret)
}

/// Text around a secret, of the same characters, so that it may run into
/// the secret on either side.
fn noise(g: &mut Gen) -> String {
    let characters: Vec<char> = "abcdef0123*=\n ".chars().collect();
    g.many(0, 10, |g| *g.pick(&characters))
        .into_iter()
        .collect()
}

#[test]
fn a_long_secret_is_gone_whatever_surrounds_it() {
    check(|g| {
        let (secret, before, after) = (secret(g), noise(g), noise(g));
        let masked = registered(&[&secret]).mask(&format!("{before}{secret}{after}"));
        assert!(!masked.contains(&secret), "{masked:?}");
    });
}

#[test]
fn no_secret_survives_however_several_are_interleaved() {
    check(|g| {
        let (secrets, noise) = (secrets(g), noise(g));
        let there_and_back: Vec<String> = secrets
            .iter()
            .chain(secrets.iter().rev())
            .cloned()
            .collect();
        let masked = registered(&secrets).mask(&there_and_back.join(&noise));
        assert!(!secrets.iter().any(|s| masked.contains(s)), "{masked:?}");
    });
}

#[test]
fn masking_what_is_masked_changes_nothing() {
    check(|g| {
        let (values, noise) = (secrets(g), noise(g));
        let secrets = registered(&values);
        let masked = secrets.mask(&values.join(&noise));
        assert_eq!(secrets.mask(&masked), masked);
    });
}

#[test]
fn a_value_holds_no_secret_once_masked_in_its_strings_or_its_keys() {
    check(|g| {
        let (secret, noise) = (secret(g), noise(g));
        let value = holding(
            &format!("{noise}{secret}"),
            &format!("{secret}{noise}"),
            &secret,
        );
        let masked = registered(&[&secret]).mask_value(&value);
        let texts = |v: &Value| lask_eval::json::to_json(v);
        let mut left = vec![texts(&masked)];
        while let Some(json) = left.pop() {
            use lask_syntax::json::Json;
            match json {
                Json::String(s) => assert!(!s.contains(&secret), "{s:?}"),
                Json::Array(items) => left.extend(items),
                Json::Object(fields) => {
                    for (key, value) in fields {
                        assert!(!key.contains(&secret), "{key:?}");
                        left.push(value);
                    }
                }
                _ => {}
            }
        }
    });
}
