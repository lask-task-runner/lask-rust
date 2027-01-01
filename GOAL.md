# Goal

Rewrite Lask in Rust, with the behavior and the level of testing of Lask 0.26.0, so that it builds faster and is easier to contribute to.

The reference is [lask](https://github.com/lask-task-runner/lask) at tag `v0.26.0` (`60292dc57c2a89700b510894e1cfa5654fd9df9d`): its specification (`doc/spec.md`), its tests and its binary. It is called "the reference" below.

## Done when

Every item holds on one commit of `main`, and the output of its check has been shown.

### 1. Everything the reference does, except the Haskell EDSL

- All of the specification is implemented: the language, the prover, the runtime, the command line, dependencies, secrets, observability, the REPL, completion and the language server.
- Left out: the Haskell API (`Language.Lask.Embed` and what tests it, `example/03-edsl`, chapter 10 of `compatibility.md`).
- No `todo!`, `unimplemented!` or stub stands in for a feature.

### 2. The same level of testing

| Reference | Here | Check |
|---|---|---|
| Corpus: 444 `.lask` files | The same files, unchanged, all passing | `scripts/check-fixtures.sh` finds no difference from the tag |
| Golden: 26 command lines | The same `args` and `expected`, unchanged, all passing | the same script |
| End to end: 749 | The same cases, run against the Rust binary | `tests/parity.tsv` |
| Unit: 3,640, less those of the EDSL | Rust tests of the same behavior, property tests included, with at least as many cases each | `tests/parity.tsv` |
| Doctests: 187 | Rust doctests or unit tests | `tests/parity.tsv` |

- The counts are those reported when 0.26.0 was prepared. The list that counts is the one the reference's own test suites print.
- `tests/parity.tsv` has one line for each test of the reference: its name, and the Rust test that covers it. `scripts/check-parity.sh` fails when a test of the reference is missing, or a Rust test named there does not exist, is ignored or did not run.
- The only reason to leave a test out is that it tests the EDSL. A test of a Haskell internal is replaced by one of the behavior it protects.
- No test is ignored, weakened or given another expected result to make it pass. A test that needs the network or a container engine may be skipped only where the reference skips it too.

### 3. The same results as the reference

`scripts/compare.sh` runs the reference's binary and this one on the same input: the corpus, the golden projects, the examples of 0.26.0 except the EDSL, the examples in the specification and the four `lask-module-*` repositories.

- Equal: whether a program is accepted, error codes and their positions, exit codes, values, JSON output, and the commands given to the container engine.
- A lock file the reference wrote is accepted by `lask sync --frozen`.
- Free, where neither the specification nor a test fixes it: the wording and layout of text for people, and everything inside the program. Write what is natural in Rust rather than translate the Haskell.
- Any other difference is a defect here, or is listed in `DIFFERENCES.md` with its reason and agreed by the maintainer. At the end none waits for an answer.

### 4. Faster to build

Measured on one machine, the Haskell version and this one in turn, Z3 already built, and recorded in `doc/build-time.md` with the commands:

- a release build from nothing, dependencies included, takes at most half the time of the reference's;
- after a one-line change in the type checker, a debug build takes at most 15 seconds.

### 5. Easy to contribute to

- From a fresh clone, `CONTRIBUTING.md` leads to a passing `cargo test` in at most three commands.
- `ARCHITECTURE.md` says what each crate and module does, how a program flows through them, and where to add a built-in function, an error code and a command.
- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` pass. `unsafe` appears only at the boundary to Z3 and the operating system, each use with the reason it is sound.
- CI runs all of it on Linux and macOS and passes on `main`.

## Limits

- Work only in this repository. Read the others, and do not change, release or publish anything in them.
- No release, package or public announcement from here.
- Stable Rust. Dependencies under licenses compatible with MIT, maintained, and pinned in `Cargo.lock`.
- Z3 at the version the reference pins, linked statically.
- Commit small steps, and push. `PROGRESS.md` states what is done, what is next and what is undecided, so that work can resume from it alone.

## Order of work

1. Build Z3 and the skeleton; copy the fixtures; write the three scripts, so that progress is measured from the start.
2. Lexer, parser, formatter.
3. Names, types, classes, `within`, the prover. The corpus passes here.
4. Evaluator and built-ins.
5. Container runtime, images, lock files, egress, signals and cleanup.
6. Command line, dependencies, secrets, observability, REPL, completion. Golden and end-to-end tests pass here.
7. Language server.
8. Comparison with the reference, build times, documentation.

## Known risks

- **Regular expressions.** The reference uses a POSIX engine, leftmost-longest; Rust's `regex` prefers the first alternative. The results have to follow the reference.
- **Numbers.** Follow the specification for exactness and printing; `f64` may not be enough.
- **Cancellation.** The reference relies on Haskell's asynchronous exceptions. Cleanup after Ctrl-C, a timeout or a lost `race` needs its own design, tested with real processes.
- **Z3.** Its answers decide what `lask check` accepts, so the queries have to lead to the same verdicts.

## When to ask

Go on without asking, except when the specification and the reference's behavior contradict each other and the tests do not settle it, when an item above cannot be reached after three different approaches, or when a step would go beyond the limits.
