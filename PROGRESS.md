# Progress

The goal is in [GOAL.md](GOAL.md). This file says where the work stands.

## Done

- `lask-syntax`: spans, codes, diagnostics, suggestions, exact numbers,
  tokens, lexer, newline rules, syntax tree, types, parser, formatter,
  documentation comments, the two readings of command strings, and what a
  position sees. Its formatter gives what the reference's gives on 1,080
  modules, and its errors are at the same places on 30,000 mutated ones.
- `lask-testing`: random input, the files tests read, tests made of data.
- `lask-check`: modules, dependencies, names, types, classes, command
  schemas, access constraints, and the prover of refinements on Z3.
- `lask-eval`: values, the evaluator, the built-ins, the data formats and
  cancellation.
- `lask-compile`: the front end as a whole, with the checks of `within` and
  of refinement predicates. The corpus passes.
- `lask-runtime`: commands on the host and in containers, egress, files,
  recipes, telemetry, secret stores.
- `lask`: the command line, with dependencies, the REPL, completion and the
  formatter; `lask-lsp`: the language server.
- The tests: every test of the reference has one here that `tests/parity.tsv`
  names, but those of the Haskell API, which is not ported.
- `scripts/compare.sh`: no difference from the reference's binary on the
  corpus, the golden cases, the examples of the specification, the example
  projects and the four `lask-module-*` repositories.
- The build times, in [doc/build-time.md](doc/build-time.md).
- CI on Linux and macOS, `ARCHITECTURE.md` and `CONTRIBUTING.md`.

## Next

Nothing of the goal is left. A release, and when this replaces the
reference, are for the maintainer to decide.

## Undecided

Nothing. One mapping is worth knowing: the reference's `showWithBrackets`
is code that nothing calls, and its documentation test is met by the one of
`render_predicate`, which prints the same predicates.
