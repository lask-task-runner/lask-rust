# Contributing

## Set up

You need stable Rust ([rustup.rs](https://rustup.rs)), a C++20 compiler with `<format>` (GCC 13, or a recent Clang), CMake, Python 3 and Git. macOS has the compiler in the Command Line Tools.

```sh
git clone --recurse-submodules https://github.com/lask-task-runner/lask-rust && cd lask-rust
tools/z3/build.sh
cargo test
```

`tools/z3/build.sh` builds the static library of Z3 that the type checker calls. It takes some minutes, once: the library stays in `.z3`.

`cargo test` needs no container engine. The tests that run containers use a script in place of the engine, [fake-engine.sh](crates/lask/tests/cli/fake-engine.sh). A few tests fetch the dependencies of the examples from GitHub, and fail without a network.

The tests take some minutes. Those named `prover::` ask Z3 about programs made at random, and very rarely one question takes an hour, as Z3 bounds its work by its own count rather than by time: stop such a run and begin again, which CI does by `scripts/test-in-time.sh`.

To run what you built:

```sh
cargo run -p lask -- run --module example/02-language/01-values-and-types/main.lask
```

## Change something

[ARCHITECTURE.md](ARCHITECTURE.md) says which crate does what, and where a built-in function, an error code and a command are added. The language is specified in [doc/spec.md](doc/spec.md), which the code and the tests refer to by section.

Tests are beside what they test, in `crates/<crate>/tests`. While you work, run those of one crate, or those with a word in their name:

```sh
cargo test -p lask-check
cargo test -p lask --test cli -- envs
```

| To test | Add |
|---|---|
| that a program is accepted, or refused with a code at a line | a module in `tests/fixtures/corpus`, with `// expect: <code>` at the end of the line |
| the exact output of a command | a directory in `tests/fixtures/golden`, with the files `args` and `expected` |
| a command line, its exit code and what it asks of the engine | a test in `crates/lask/tests/cli` |
| a function | a test in `crates/<crate>/tests`, or an example in its documentation |
| a property | a test with `lask_testing::random::check`; one that fails says how to repeat it |

Until this replaces the reference, the fixtures stay as the reference has them, which `scripts/check-fixtures.sh` checks: put a new case in the tests of a crate.

## Before a pull request

CI runs these on Linux and macOS:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
scripts/check-parity.sh    # each test of the reference has one here that passes
scripts/check-fixtures.sh  # the fixtures are those of the reference
scripts/compare.sh         # the results are those of the reference's binary
```

The last three are about the [reference](https://github.com/lask-task-runner/lask), the Haskell implementation that this one replaces. `scripts/compare.sh` takes some minutes; give it a part of a name, as in `scripts/compare.sh corpus/within`, to compare only some. A difference in results is a defect, unless [DIFFERENCES.md](DIFFERENCES.md) has it.

`unsafe` is only for calling Z3 and the operating system, with a `SAFETY` comment that says why it is sound. Today only `lask-z3` has any.
