# Progress

The goal is in [GOAL.md](GOAL.md). This file says where the work stands.

## Done

- `lask-syntax`: spans, codes, diagnostics, suggestions, exact numbers,
  tokens, lexer, newline rules, syntax tree, types, parser, formatter,
  documentation comments, the two readings of command strings, and what a
  position sees. Its formatter gives what the reference's gives on 1,080
  modules, and its errors are at the same places on 30,000 mutated ones.
- `lask-testing`: random input, the files tests read, tests made of data.
- The fixtures, `scripts/check-fixtures.sh` and `scripts/check-parity.sh`.
  `tests/parity.tsv` has the tests ported so far.

## Next

- `lask-check`: modules, names, types, classes, `within`, the prover. The
  corpus passes.
- `scripts/compare.sh`, and CI.

## Undecided

Nothing.
