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
- The fixtures, `scripts/check-fixtures.sh` and `scripts/check-parity.sh`.
  `tests/parity.tsv` has the tests ported so far.

## Next

- `lask`: the command line. The golden and end-to-end tests pass.
- `lask-lsp`, `scripts/compare.sh`, CI, build times and documentation.

## Undecided

Nothing.
