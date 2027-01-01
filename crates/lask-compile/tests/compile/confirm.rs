//! Confirmation declared in the project file (spec 5, 11.2): what `lask
//! check` says of it, and what is asked before a call.

use lask_check::loader::Files;
use lask_check::resolve::entry_public_values;
use lask_compile::confirm::{Prompt, confirmation, describe_rule, rule_for};
use lask_compile::{Compiled, compile};
use lask_eval::value::Value;
use lask_syntax::code::ErrorCode::*;
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::number::Number;
use lask_testing::files::TempDir;

const TASKS: &str = r#"deploy(--env: String = "staging"): String = env
dynamic(--env: String = get_env_or("TARGET", "staging")): String = env
destroy(): String = "gone"
reset_db(db: String, --force: Bool = false): String = db
scale(--count: Number = 1): Number = count
release(): String = deploy(env = "prod")
"#;

const PROJECT: &str = r##"{"confirm": {
    "deploy": {"when": {"env": ["prod", "production"]}},
    "destroy": {},
    "reset_db": {"phrase": "reset #{db}"},
    "scale": {"when": {"count": [0]}}
}}"##;

fn compiled(source: &str, project: &str) -> Result<Compiled, Vec<Diagnostic>> {
    let dir = TempDir::new();
    dir.write("lask.json", project);
    compile(&Files, &dir.write("main.lask", source))
}

fn errors(source: &str, project: &str) -> Vec<Diagnostic> {
    compiled(source, project).err().unwrap_or_default()
}

/// What is asked before a call of a function with these arguments.
fn prompt(c: &Compiled, name: &str, pos: &[Value], kws: &[(&str, Value)]) -> Option<Prompt> {
    let public = entry_public_values(&c.program, &c.scopes);
    let (name, key) = public.iter().find(|(n, _)| **n == *name)?;
    let (_, rule) = rule_for(&c.program, &c.scopes, key)?;
    let kws: Vec<_> = kws.iter().map(|(k, v)| ((*k).into(), v.clone())).collect();
    confirmation(name, rule, &c.core.decls[key], pos, &kws)
}

fn asks(function: &str, matched: &[&str], phrase: &str) -> Option<Prompt> {
    Some(Prompt {
        function: function.into(),
        matched: matched.iter().map(|m| m.to_string()).collect(),
        phrase: phrase.into(),
    })
}

fn tasks(project: &str) -> Compiled {
    compiled(TASKS, project).unwrap_or_else(|e| panic!("{e:?}"))
}

#[test]
fn accepts_entries_that_refer_to_the_program() {
    assert_eq!(errors(TASKS, PROJECT), []);
}

#[test]
fn reports_a_function_that_is_not_there_where_the_key_is_written() {
    let errors = errors(TASKS, "{\n  \"confirm\": {\n    \"deploi\": {}\n  }\n}");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, ModuleConfirmTarget);
    assert_eq!(errors[0].span.start().unwrap().line, 3);
    assert_eq!(errors[0].suggestions, ["deploy"]);
}

#[test]
fn reports_a_parameter_a_value_or_an_interpolation_that_does_not_fit() {
    let project = r##"{"confirm": {
        "deploy": {"when": {"environment": ["prod"]}},
        "scale": {"when": {"count": ["zero"]}},
        "reset_db": {"phrase": "reset #{database}"}
    }}"##;
    let codes: Vec<_> = errors(TASKS, project).iter().map(|d| d.code).collect();
    assert_eq!(codes, [ModuleConfirmTarget; 3]);
}

#[test]
fn checks_every_entry_whether_or_not_anything_calls_the_function() {
    let errors = errors("a(): String = \"a\"\n", r#"{"confirm": {"b": {}}}"#);
    let codes: Vec<_> = errors.iter().map(|d| d.code).collect();
    assert_eq!(codes, [ModuleConfirmTarget]);
}

#[test]
fn always_asks_without_a_condition_for_the_name_of_the_function() {
    let c = tasks(PROJECT);
    assert_eq!(
        prompt(&c, "destroy", &[], &[]),
        asks("destroy", &[], "destroy")
    );
}

#[test]
fn asks_only_when_a_condition_holds_for_the_matched_value() {
    let c = tasks(PROJECT);
    let deploy = |env: &str| prompt(&c, "deploy", &[], &[("env", env.into())]);
    assert_eq!(deploy("prod"), asks("deploy", &["env=prod"], "prod"));
    assert_eq!(deploy("dev"), None);
}

#[test]
fn takes_a_literal_default_into_account() {
    let c = tasks(r#"{"confirm": {"deploy": {"when": {"env": ["staging"]}}}}"#);
    let expected = asks("deploy", &["env=staging"], "staging");
    assert_eq!(prompt(&c, "deploy", &[], &[]), expected);
}

#[test]
fn asks_when_a_condition_is_on_a_default_known_only_once_the_run_starts() {
    let c = tasks(r#"{"confirm": {"dynamic": {"when": {"env": ["prod"]}}}}"#);
    let expected = asks("dynamic", &["env=<default>"], "dynamic");
    assert_eq!(prompt(&c, "dynamic", &[], &[]), expected);
}

#[test]
fn fills_a_phrase_from_the_arguments_and_compares_values_of_any_type() {
    let c = tasks(PROJECT);
    assert_eq!(
        prompt(&c, "reset_db", &["main".into()], &[]),
        asks("reset_db", &[], "reset main")
    );
    let zero = Number::from(0i64).into();
    assert_eq!(
        prompt(&c, "scale", &[], &[("count", zero)]),
        asks("scale", &["count=0"], "0")
    );
}

#[test]
fn applies_to_the_function_called_and_not_to_what_it_calls() {
    assert_eq!(prompt(&tasks(PROJECT), "release", &[], &[]), None);
}

#[test]
fn follows_a_re_export_to_the_declaration() {
    let dir = TempDir::new();
    dir.write(
        "lib.lask",
        "deploy(--env: String = \"staging\"): String = env\n",
    );
    dir.write("lask.json", r#"{"confirm": {"ship": {}}}"#);
    let main = dir.write(
        "main.lask",
        "export { deploy as ship } from \"./lib.lask\"\n",
    );
    let c = compile(&Files, &main).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(prompt(&c, "ship", &[], &[]), asks("ship", &[], "ship"));
}

#[test]
fn describes_the_parameters_and_values_of_a_rule() {
    let c = tasks(PROJECT);
    let public = entry_public_values(&c.program, &c.scopes);
    let describe = |name: &str| {
        let (_, key) = public.iter().find(|(n, _)| **n == *name).unwrap();
        rule_for(&c.program, &c.scopes, key).map(|(_, rule)| describe_rule(rule))
    };
    assert_eq!(
        describe("deploy").unwrap(),
        "requires confirmation when env is prod or production"
    );
    assert_eq!(describe("destroy").unwrap(), "requires confirmation");
    assert_eq!(describe("release"), None);
}
