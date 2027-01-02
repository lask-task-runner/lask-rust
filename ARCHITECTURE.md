# Architecture

Lask is a task runner. A project has a module, `main.lask`, in a small typed language; its functions are the tasks, and their commands declare the environment they run in, mostly a container. What the language and the program do is specified in [doc/spec.md](doc/spec.md), and comments refer to it by section, as in "spec 10.11".

## The crates

Each crate uses only those above it.

| Crate | What it does |
|---|---|
| [`lask-syntax`](crates/lask-syntax) | The surface language: lexer, parser, syntax tree, formatter. Also what everything shares: positions, error codes, diagnostics, exact numbers, JSON, types as values |
| [`lask-z3`](crates/lask-z3) | The calls of Z3, and the only `unsafe` code |
| [`lask-check`](crates/lask-check) | The static analysis: loading modules, names, types, the proofs of refinements. Its result is the core language. Also the project file, the lock file and the cache of dependencies |
| [`lask-eval`](crates/lask-eval) | Values, the evaluator of the core language, the built-in functions, and how concurrent work is cancelled. It reaches the machine only through the trait `Host` |
| [`lask-compile`](crates/lask-compile) | The front end as a whole, and the checks that need the whole program: what each command reaches (`within`), constant refinements, confirmations |
| [`lask-runtime`](crates/lask-runtime) | `Host` for real: processes, containers, images, the egress proxy, files, HTTP, secret stores, signals, logs and traces |
| [`lask-lsp`](crates/lask-lsp) | The language server |
| [`lask`](crates/lask) | The command line: one module for each command |
| [`lask-testing`](crates/lask-testing) | What the tests share. No other crate depends on it but for its tests |

Each source file opens with what it is for. Start with the `lib.rs` of a crate.

## How a program flows through

`lask run build` goes through these, in order:

1. `lask::args` reads the command line by the table in `lask::commands`, which calls `lask::run`.
2. `lask_compile::compile` calls the front end:
   1. `lask_check::loader` reads the module and those it imports. `lask_syntax` turns each into tokens (`lexer`), ends the statements (`layout`) and makes the tree (`parser`, `ast`).
   2. `lask_check::resolve` finds what each name refers to.
   3. `lask_check::elaborate` checks the types, and translates each declaration to the core language (`lask_check::core`): environments are explicit there, and classes are specialized away.
   4. `lask_check::prove` proves that values fit refined types, by asking Z3 (`lask_check::prover`).
   5. `lask_compile::uses` and `check` compare what each command can reach with the `within` that covers it.
3. `lask::codec` reads the arguments of the function.
4. `lask_eval::eval` evaluates the core of the function. A built-in is a case in `lask_eval::builtins`.
5. For a command, the evaluator calls `Host::run`. `lask_runtime::environment` implements it: it finds the image the lock file pins, compares once more what is reached with the `within` (`lask_eval::guard`), and starts the client of the container engine (`container::run`, `process`).
6. What happens is told as events (`lask_eval::events`), which `lask_runtime::telemetry` writes as logs, a summary and traces. `lask_eval::secrets` masks secrets in them.

An error before evaluation is a `Diagnostic`, and the front end collects as many as it can. An error at run time is a `Failure`, which `try` catches. A computation that is to end early, because of Ctrl-C, a timeout or a lost `race`, is told so through its `Task`: what waits checks it, and what was started is stopped on the way out.

The language server and `lask repl` use the same front end, on text that is not in a file.

## Where to add

### A built-in function

1. Its signature and documentation in [builtins.txt](crates/lask-check/src/builtins/builtins.txt), under the section of the specification. Hover, completion and the checker read it there.
2. What it does, as a case of `call` in [lask-eval/src/builtins.rs](crates/lask-eval/src/builtins.rs).
3. If it has an effect outside the program, its name in `is_effectful` in [lask-check/src/builtins/mod.rs](crates/lask-check/src/builtins/mod.rs).
4. If predicates of refinements may use it, its name in [predicate.rs](crates/lask-check/src/elaborate/predicate.rs) and what Z3 is told of it in [prove/builtins.rs](crates/lask-check/src/prove/builtins.rs).
5. Examples in [builtin_examples.rs](crates/lask-eval/tests/builtin_examples.rs). A test fails where a built-in has none.

### An error code

1. A variant of `ErrorCode` in [lask-syntax/src/code.rs](crates/lask-syntax/src/code.rs), with its text in `ALL` and `text`, and its row in chapter 14 of the specification.
2. `Diagnostic::new(code, stage, span, message)` where a check finds it, or `Failure::runtime(code, message)` where a run does.
3. What raises it in `trigger` in [codes.rs](crates/lask/tests/documented/codes.rs), which has an example of every code.

### A command of `lask`

1. A `Command` in the table in [lask/src/commands.rs](crates/lask/src/commands.rs). Parsing, `--help` and shell completion all come from it.
2. Its action, `fn(&Matches) -> Done`, in a module of its own beside the others.
3. Tests in [crates/lask/tests/cli](crates/lask/tests/cli), which run the program in a temporary project.

### Syntax

1. The token in `token.rs` and `lexer.rs`, the tree in `ast.rs` and the rule in `parser.rs` of [lask-syntax](crates/lask-syntax/src).
2. How it is formatted, in `printer.rs`.
3. Its type and its core form, in [lask-check/src/elaborate](crates/lask-check/src/elaborate).
4. A module for what is accepted and one for each error, in the corpus.

## What is not here

The egress proxy that runs beside a container (spec 10.12) is an image that the reference builds and publishes, pinned by its digest in [egress.rs](crates/lask-runtime/src/container/egress.rs). Z3 is built from its source release by [tools/z3/build.sh](tools/z3/build.sh).
