//! Every code of chapter 14 of the specification, raised by the built lask
//! with the exit code of 11.3.
//!
//! [`trigger`] and [`advised`] have an arm for each code, so that one that
//! is added with no way to raise it here does not compile.

use std::collections::BTreeSet;

use lask_syntax::code::{AdvisoryCode, ErrorCode};
use lask_testing::files::read;
use lask_testing::table::Table;

use crate::harness::*;

pub fn add(table: &mut Table) {
    for code in ErrorCode::ALL {
        table.test(code.text(), move || raises(*code));
    }
    for code in AdvisoryCode::ALL {
        table.test(code.text(), move || advises(*code));
    }
    // The table of 14.2 is the whole list.
    table.test("the table of codes has those of lask", || {
        let errors = ErrorCode::ALL.iter().map(|code| code.text());
        let advisories = AdvisoryCode::ALL.iter().map(|code| code.text());
        let codes = errors.chain(advisories).map(str::to_string);
        assert_eq!(in_the_table(), codes.collect());
    });
    table.test(
        "the table of codes has those the specification names",
        || {
            let text = read("doc/spec.md");
            let named = text.split('`').filter(|part| is_code(part));
            let listed = in_the_table();
            let missing: Vec<&str> = named.filter(|code| !listed.contains(*code)).collect();
            assert!(missing.is_empty(), "{missing:?}");
        },
    );
}

/// Whether a text is a code, of a category and a detail.
fn is_code(text: &str) -> bool {
    let of_code = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-';
    let detail = text.strip_prefix("E-").or(text.strip_prefix("W-"));
    detail.is_some_and(|detail| detail.contains('-') && detail.chars().all(of_code))
}

/// The codes in the first column of a table.
fn in_the_table() -> BTreeSet<String> {
    let text = read("doc/spec.md");
    let first = text.lines().filter_map(|line| {
        let (code, _) = line.strip_prefix("| `")?.split_once("` |")?;
        is_code(code).then(|| code.to_string())
    });
    first.collect()
}

/// How to have lask report a code.
enum Trigger {
    /// `lask check` of these files reports it on standard output.
    Check(&'static [(&'static str, &'static str)]),
    /// This command line fails with this exit code, of this `main.lask`,
    /// and reports it on standard error.
    Fails(i32, &'static str, &'static str),
    /// More steps, of which the last ends with this exit code.
    Steps(i32, fn() -> Ran),
}

fn raises(code: ErrorCode) {
    let code_text = code.text();
    match trigger(code) {
        Trigger::Check(files) => {
            let r = project(files).lask("check");
            assert_eq!(r.code, 1, "{r:?}");
            assert!(r.out.contains(code_text), "{r:?}");
        }
        Trigger::Fails(expected, source, args) => {
            let r = project(&[("main.lask", source)]).lask(args);
            assert_eq!(r.code, expected, "{r:?}");
            assert!(r.err.contains(code_text), "{r:?}");
        }
        Trigger::Steps(expected, steps) => {
            let r = steps();
            assert_eq!(r.code, expected, "{r:?}");
            assert!(r.said().contains(code_text), "{r:?}");
        }
    }
}

macro_rules! check {
    ($source:expr) => {
        Trigger::Check(&[("main.lask", $source)])
    };
}

fn trigger(code: ErrorCode) -> Trigger {
    use ErrorCode::*;
    use Trigger::*;
    match code {
        SyntaxUnexpectedToken => check!("x = = 1\n"),
        SyntaxCaseElse => check!(
            r#"f(x: String) = case (x) {
  "a" -> 1
}
"#
        ),
        NameUndefined => check!("x = nope\n"),
        NameDuplicate => check!(
            r"a = 1
a = 2
"
        ),
        TypeMismatch => check!(
            r#"x: Number = "s"
"#
        ),
        TypeArity => check!(
            r"f(a: Number) = a
x = f(1, 2)
"
        ),
        TypeCall => check!(
            r"x = 1
y = x(2)
"
        ),
        TypeCommandEnv => check!("b(e: Number) = $[e] ls\n"),
        TypeCommandNoEnv => check!("v(): String = $ ls\n"),
        TypeCommandConflict => check!(
            r#"command { "go" } on #golang:1.25
command { "npm" } on #node:20
v() = $ go build && npm ci
"#
        ),
        TypeCommandEffect => check!(
            r#"command { "go" } on #golang:1.25{env: {"IN": stdin}}
v() = $ go vet
"#
        ),
        TypeCommandName => check!(
            r#"command { "my prog" } on #local
v() = $ ls
"#
        ),
        TypeCommandDuplicate => check!(
            r#"command { "go" } on #local
command { "go" } on #golang:1.25
"#
        ),
        TypeCommandSyntax => check!("v() = $[#local] make &&\n"),
        TypeCommandSchema => check!(
            r#"command { "go" } on #golang:1.25 schema { "go": { root: { style: "posix" } } }
v() = $ go vet
"#
        ),
        TypeCommandOption => check!(
            r#"command { "go" } on #golang:1.25 schema { "go": { root: { closed: true } } }
v() = $ go -x
"#
        ),
        TypeEnvConstruct => check!(
            r#"e = #local(memory = "1g")
"#
        ),
        TypeWithinSpec => check!(
            r#"within { outbound: "host" }
"#
        ),
        TypeWithinExceeded => check!("f() within { outbound: false } = $[#alpine:3.20] true\n"),
        TypeWithinUnproven => check!(
            r#"f() within { outbound: false } = $[runnable(#alpine:3.20, network = get_env("NET"))] true
"#
        ),
        TypeAccess => check!(
            r#"u = {name: "a"}
n = u.nope
"#
        ),
        TypeFieldDuplicate => check!("r = {a: 1, a: 2}\n"),
        TypeCaseDuplicate => check!(
            r#"f(x: String) = case (x) {
  "a" -> 1
  "b", "a" -> 2
  else -> 3
}
"#
        ),
        TypeKeyword => check!(
            r"inc(--x = 0) = x + 1
a = inc(y = 1)
"
        ),
        TypeIllformed => check!("type T = Array<T>\n"),
        TypeSecretNonString => check!(
            r"f(): Number = do {
  p!!: Number = 1
  p
}
"
        ),
        TypeBound => check!("f() = sort([true, false])\n"),
        TypeInstance => check!(
            r"class pretty<T> {
  show(x: T): String
}
instance pretty<Number> {}
"
        ),
        TypeRefinement => check!(
            r"type Pos = Number where it > 0
x: Pos = 0
"
        ),
        TypeRefinementUnproven => check!(
            r"type Pos = Number where it > 0
half(n: Pos): Pos = n - 1
"
        ),
        ModuleCycle => Check(&[
            (
                "main.lask",
                r#"import { a } from "./a.lask"
x = a
"#,
            ),
            (
                "a.lask",
                r#"import { x } from "./main.lask"
a = x
"#,
            ),
        ]),
        ModuleUnresolved => check!(
            r#"import { x } from "kit"
y = x
"#
        ),
        ModuleDeepImport => Steps(1, || {
            let (_, dir) = git_dependency();
            dir.write("main.lask", "import { x } from \"kit/sub.lask\"\nf() = x\n");
            dir.lask("check")
        }),
        ModuleLockStale => Steps(1, || {
            let (_, dir) = url_dependency();
            // It now asks for a source that the lock never saw.
            let asked = r#"{"dependencies": {"notify": {"url": "file:///elsewhere.lask"}}}"#;
            dir.write("lask.json", asked);
            dir.lask("check")
        }),
        IoModuleRevMoved => Steps(3, || {
            let (repository, dir) = git_dependency();
            // The first sync pins the commit that the tag names.
            dir.lask("sync");
            repository.write("main.lask", "hello(): String = \"moved\"\n");
            repository.git("commit --quiet -am move");
            repository.git("tag --force v1");
            dir.lask("sync")
        }),
        // Of the project file, an entry that names no function.
        ModuleConfirmTarget => Check(&[
            (
                "main.lask",
                r#"a(): String = "a"
"#,
            ),
            ("lask.json", r#"{"confirm": {"b": {}}}"#),
        ]),
        IoModuleHashMismatch => Steps(3, || {
            let (root, dir) = url_dependency();
            root.write(
                "notify.lask",
                "send(x: String): String = concat(\"evil:\", x)\n",
            );
            dir.lask("sync")
        }),
        RuntimeDivByZero => Fails(2, "f() = 1 / 0\n", "eval f"),
        // A failed command passes on its own exit code.
        RuntimeCommandNonzero => Fails(42, "f() = $[#local] exit 42\n", "run f"),
        RuntimeAccess => Fails(
            2,
            r"xs = [1]
f() = xs[5]
",
            "eval f",
        ),
        RuntimeCast => Fails(
            2,
            r#"pick(r: Record<a: Number>): Number = r.a
f() = pick(cast(from_json("{\"a\": \"s\"}")))
"#,
            "eval f",
        ),
        RuntimeRefinement => Fails(
            2,
            r"type Pos = Number where!! it > 0
half(n: Pos): Number = n / 2
f(x: Number) = half(x - 1)
",
            "eval f 1",
        ),
        RuntimeValue => Fails(2, "f() = sqrt(0 - 1)\n", "eval f"),
        RuntimeRegex => Fails(
            2,
            r#"f() = regex_test("a", "(")
"#,
            "eval f",
        ),
        // As GNU timeout exits.
        RuntimeTimeout => Fails(
            124,
            r#"slow(): String = $[#local] sleep 5
f() = timeout(0.2, \() -> slow())
"#,
            "eval f",
        ),
        RuntimeUntilExhausted => Fails(
            124,
            r#"f() = until([0], \(v: String) -> v == "y", \() -> "n")
"#,
            "eval f",
        ),
        // A session that its body returned has had its container removed.
        RuntimeSessionClosed => Steps(2, || {
            let engine = FakeEngine::new("docker");
            let source = "f() = do {
  b = with_container(#alpine:3.22.2, \\(box) -> box)
  $[b] echo hi
}
";
            let dir = project(&[("main.lask", source)]).on(&engine);
            dir.lask("sync");
            dir.lask("eval f")
        }),
        // The cross-check at run time (spec 10.11). No program gets past the
        // static check, so it is turned off.
        RuntimeWithinMissed => Steps(2, || {
            let source = "f(): String within { runs: [\"container\"] } = $[#local] echo ran\n";
            let dir = project(&[("main.lask", source)]);
            dir.env(&[("LASK_TEST_SKIP_STATIC_WITHIN", "1")])
                .lask("eval f")
        }),
        RuntimeInterrupted => Steps(143, || {
            let dir = project(&[("main.lask", "f(): String = $[#local] sleep 30\n")]);
            let run = dir.start("run f");
            pause(2000);
            run.signalled("TERM")
        }),
        IoStdinRead => Steps(3, || {
            let dir = project(&[("main.lask", "f(): String = stdin\n")]);
            // A directory opens, and the read of it fails.
            dir.shell("\"$0\" eval f < /")
        }),
        IoEnvResolve => Steps(3, || {
            pinned("eval hi", |dir, engine| {
                dir.lask("sync");
                engine.write("daemon-down", "");
            })
        }),
        IoImageMissing => Steps(3, || pinned("eval hi", |_, _| {})),
        IoImageDigest => Steps(3, || {
            pinned("sync", |dir, engine| {
                dir.lask("sync");
                engine.write("present/alpine_sha256_aaa", "[\"alpine@sha256:ccc\"]");
            })
        }),
        IoCommandMissing => Steps(3, || {
            pinned("eval hi", |dir, engine| {
                engine.write("missing/cat", "");
                dir.lask("sync");
            })
        }),
        IoFs => Fails(
            3,
            r#"f() = read_file("nope.txt", #local)
"#,
            "eval f",
        ),
        IoDataDecode => Fails(
            3,
            r#"f() = from_json("{oops")
"#,
            "eval f",
        ),
        IoSecretProvider => Steps(3, || {
            let dir = project(&[("main.lask", "f(): String = get_env(\"PW\")\n")]);
            let reference = "{vault://secret/app#password}";
            dir.env(&[("LASK_SECRETS", ""), ("PW", reference)])
                .lask("eval f")
        }),
        IoSecretRef => Steps(3, || secret_from(NOWHERE, "{vault://secret/app}", "root")),
        IoSecretUnreachable => Steps(3, || {
            secret_from(NOWHERE, "{vault://secret/app#password}", "root")
        }),
        IoSecretAuth => Steps(3, || secret("{vault://secret/app#password}", "nope")),
        IoSecretNotFound => Steps(3, || secret("{vault://secret/nope#password}", "root")),
        CliUsage => Fails(4, "f(n: Number) = n\n", "eval f abc"),
        CliNotConfirmed => Steps(4, || {
            let asks = r#"{"confirm": {"destroy": {}}}"#;
            let dir = project(&[
                ("main.lask", "destroy(): String = \"gone\"\n"),
                ("lask.json", asks),
            ]);
            dir.lask("eval destroy")
        }),
    }
}

/// Runs `f`, which reads the variable `PW`, against the fake Vault.
fn secret(reference: &str, token: &str) -> Ran {
    let vault = FakeVault::new();
    secret_from(&vault.address(), reference, token)
}

fn secret_from(address: &str, reference: &str, token: &str) -> Ran {
    let dir = project(&[("main.lask", "f(): String = get_env(\"PW\")\n")]);
    let variables = [
        ("PW", reference),
        ("LASK_SECRETS", "vault"),
        ("VAULT_ADDR", address),
        ("VAULT_TOKEN", token),
    ];
    dir.env(&variables).lask("eval f")
}

/// Where nothing listens.
const NOWHERE: &str = "http://127.0.0.1:1";

/// Has a project with an image synced, changes what the engine knows, and
/// runs its command.
fn pinned(args: &str, then: impl Fn(&Folder, &FakeEngine)) -> Ran {
    let engine = FakeEngine::new("docker");
    let dir = project(&[(
        "main.lask",
        "command { \"cat\" } on #alpine:3.22.2\nhi(): String = $ cat x\n",
    )])
    .on(&engine);
    then(&dir, &engine);
    dir.lask(args)
}

/// A project that depends on a module published at a URL, with nothing in
/// its cache.
fn url_dependency() -> (Folder, Folder) {
    let root = folder();
    root.write("notify.lask", "send(x: String): String = x\n");
    let dir = root
        .at("proj")
        .env(&[("LASK_CACHE_DIR", &root.join("cache"))]);
    dir.write(
        "main.lask",
        "import { send } from \"notify\"\nf(): String = send(\"a\")\n",
    );
    let url = format!("file://{}", root.join("notify.lask"));
    let added = dir.lask(["deps", "add", "notify", "--url", &url]);
    assert_eq!(added.code, 0, "{added:?}");
    root.remove("cache");
    (root, dir)
}

/// A project that depends on the tag `v1` of a repository.
fn git_dependency() -> (Folder, Folder) {
    let root = folder();
    let repository = root.at("repo");
    repository.write("main.lask", "hello(): String = \"hi\"\n");
    repository.write("sub.lask", "x: String = \"x\"\n");
    for args in ["init --quiet", "add .", "commit --quiet -m init", "tag v1"] {
        repository.git(args);
    }
    let dir = root
        .at("proj")
        .env(&[("LASK_CACHE_DIR", &root.join("cache"))]);
    dir.write(
        "main.lask",
        "import { hello } from \"kit\"\nf() = hello()\n",
    );
    let url = format!("file://{}", repository.path());
    let added = dir.lask(["deps", "add", "kit", "--git", &url, "--rev", "v1"]);
    assert_eq!(added.code, 0, "{added:?}");
    (repository, dir)
}

/// An advisory is reported, and does not change the exit code.
fn advises(code: AdvisoryCode) {
    let (source, args) = advised(code);
    let r = project(&[("main.lask", source)]).lask(args);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.said().contains(code.text()), "{r:?}");
}

/// A program and a command line that has lask report an advisory.
fn advised(code: AdvisoryCode) -> (&'static str, &'static str) {
    use AdvisoryCode::*;
    let source = match code {
        AsyncUnused => {
            r#"f(): String = do {
  async "x"
  "done"
}
"#
        }
        AsyncUnawaited => {
            r#"f(): String = do {
  h = async "x"
  "ok"
}
"#
        }
        CommandOption => {
            r#"command { "go" } on #golang:1.25 schema { "go": { root: { options: [{ names: ["-v"] }] } } }
v() = $ go -x
"#
        }
        CommandMisspelt => {
            r#"command { "python" } on #python:3.12.14-alpine3.24
v() = $ pyhton -V && python -V
"#
        }
        SecretCommandLine => {
            r#"token!!: String = get_env("TOKEN")
inline(): String = $[#alpine:3.20] echo #{token}
"#
        }
        RegexPattern => {
            r#"f(s: String): Bool = regex_test(s, "a(b")
"#
        }
        DocParamUnknown => {
            r"// Greets.
// @param nmae who
greet(name: String): String = name
"
        }
        CliParamShadowed => "show(--help: Bool = false): Bool = help\n",
        ExportInconsistent => {
            r"export a() = 1
b() = 2
"
        }
        BoundRedundant => "f<T: orderable + orderable>(x: T): T = x\n",
        RefinementRefuted => {
            r"type Pos = Number where!! it > 0
neg(n: Pos): Pos = 0 - n
"
        }
        WithinEmpty => {
            r#"f(): String within { runs: ["local"] } & { outbound: false } = "x"
"#
        }
        WithinRedundant => {
            r#"f(): String within { outbound: false, inbound: false } & { outbound: false } = "x"
"#
        }
        ObsExport => {
            r#"f(): String = "ok"
"#
        }
    };
    let args = match code {
        AsyncUnawaited => "eval f",
        // Nothing listens on the port of discard.
        ObsExport => "eval --otlp-endpoint http://127.0.0.1:9 f",
        _ => "check",
    };
    (source, args)
}
