# The access checks, proved in Lean

An experiment. The checks of `within` (spec 10.11) are written again as a model in [Lean](https://lean-lang.org), theorems are proved of the model, and the Rust functions are held to it on random input. Nothing of this is in `lask`, and `cargo test` does not need it.

## What is proved

| Theorem | In words |
|---|---|
| `within_permits` | What a container within a constraint can do, the constraint permits: for every path, volume, host and port, though the check looks only at what is listed |
| `tableWithin_iff` | Comparing two `files` tables at their keys is comparing them at every path |
| `Host.covers_iff` | One `egress` host covers another exactly when it stands for every host the other does |
| `implies_sound` | When a constraint implies another, every use within the first is within the second, if its run options are known |
| `implies_exact` | When it does not, some use is within the first and not within the second, if both constraints are `Plain` |

## What does not hold

The conditions of the last two are needed. Each case is an example in [Exact.lean](Within/Exact.lean), and `lask check` of both implementations does the same. None of them admits a use that a constraint refuses.

- `runs: ["container"]` implies `files: "rw"`, so `W-WITHIN-REDUNDANT` says that the second adds nothing. But it refuses a container whose `base_access` is computed (`E-TYPE-WITHIN-UNPROVEN`), and the first does not.
- `volumes: { "/etc": "ro" }` does not imply `volumes: false`, though it admits no volume either: one under `/etc` gives the host.
- `secrets: []` does not imply `secrets: false`, though it admits no secret either.

## What is not covered

- The model is proved, not the Rust code. That the two decide alike is tested, on a million random cases at a time.
- Parsing, and the normalization of paths, come before the model.
- How the constraints and the uses of a program are found (`lask-compile`) is not modelled, and neither is what the engine, the proxy and the operating system do with the options. Links on the host are not followed.
- `lask check` lets the use of a secret through by its name and channel; what an expression carries is not modelled.

## To run it

Install the Lean of [lean-toolchain](lean-toolchain), for example with [elan](https://github.com/leanprover/elan), so that `lake` is on `PATH`. No other package is used. Then:

```sh
scripts/check-lean.sh
```

It builds the proofs, checks that they rest on the axioms of Lean alone, and compares a million cases. It takes a count and a seed, to run a comparison again.

- [Model.lean](Within/Model.lean): the decisions, as the Rust code makes them
- [Meaning.lean](Within/Meaning.lean): what paths, hosts and ports they speak of
- [Sound.lean](Within/Sound.lean), [Exact.lean](Within/Exact.lean): the theorems
- [Compare.lean](Compare.lean) and [within_cases.rs](../crates/lask-check/examples/within_cases.rs): the comparison
