# Goal: the static guarantees of Lask, proved

What `lask check` promises of a program it accepts is proved in Lean, for the whole core language, from the types to the accesses a run makes. The Rust code is held to the model by comparison.

"Spec" is `doc/spec.md`. "The core language" is `CoreKind` in `crates/lask-check/src/core.rs`, with its statements, contracts and types.

## Done when

Every item holds on one commit of `main`, and the output of its check has been shown.

### 1. The whole core language is modelled

- Every constructor of the core language, every type of spec chapter 4 and every built-in of chapter 15 is in the model. `lean/COVERAGE.md` has a line for each: the definition that models it, and the theorems that cover it.
- `scripts/check-lean-coverage.sh` reads the constructors and the built-ins from the Rust source, and fails when one has no line, or a line names what does not exist.
- A built-in may be modelled by its signature, the errors it can raise and the uses it makes, rather than by what it computes. `COVERAGE.md` marks each such one. Those that call a function they are given, and those that use an environment, are modelled by what they do.
- Concurrent tasks are modelled with every order of their steps, and with cancellation.

### 2. These theorems are proved

Each is stated in `lean/THEOREMS.md` in words, with its name in Lean.

1. **Conformance** (4.4): it is reflexive and transitive, and a value of a type is a value of every type it conforms to. `cast` and the type heads of `case` accept exactly the values of their type.
2. **Type soundness** (4, 7, 8): a program that the type checker of the model accepts never gets stuck. Each run ends in a value of its type, ends in an error the specification gives for what was evaluated, or goes on.
3. **Classes** (4.6): a bounded declaration, specialized at types that satisfy its bounds, is well typed, and what is called is the one instance of the type.
4. **Refinements** (4.7): a value given where a refined type is asked satisfies its predicate, whether it was checked at run time or proved. The conditions the prover makes are proved to be enough; that Z3 is right when it says `unsat` is the one thing assumed of it.
5. **Reach** (10.11, Resolution): every use that any run makes is among those found for the program, with an environment and options that what was found includes.
6. **Access** (10.11): what a run of an accepted program does to files, volumes, networks and ports is permitted by every constraint that covers the use. It follows from 5 and from `within_permits`.
7. **Secrets** (6.10, 10.11, Secret flow): a secret given to a use is among those found to reach it, by the channel found. What a program works out about a secret by comparing it is left out, as the specification leaves it out.

For 2, 4, 5, 6 and 7 there is also an accepted program, in Lean, that the theorem says something of, so that none holds of nothing.

### 3. Nothing is assumed in silence

- No `sorry`, `admit`, `native_decide`, `axiom`, `unsafe`, `partial` or `implemented_by` under `lean/Within` and what is added beside it. `partial` is allowed in the programs that only read input and compare.
- `lean/Axioms.lean` prints the axioms of every theorem of `THEOREMS.md`, and `scripts/check-lean.sh` fails on any but `propext`, `Classical.choice` and `Quot.sound`.
- `lean/ASSUMPTIONS.md` lists what the theorems take as given (Z3, the container engine, the egress proxy, the operating system, the parser and the elaboration to core, each built-in modelled by its signature), and where each is a hypothesis in Lean.

### 4. The Rust code decides as the model does

`scripts/check-lean.sh` compares the two and finds no difference:

- on the core program of every module of the corpus, the golden projects and the examples: the type of each declaration, acceptance, the uses found with what each reaches, the secrets found, and the findings of each constraint;
- on the value or the error of every one of them that evaluates without an engine;
- on at least 100,000 random well-typed core programs, and as many with one fault put in;
- on the million cases of access constraints there are now.

For each theorem, at least three faults put in the Rust code are each found by the comparison. `lean/FAULTS.md` lists them, and a script puts them in a copy of the source and runs the comparison again.

### 5. It stays useful

- `cargo test` needs no Lean. `CONTRIBUTING.md` says when the model has to change, and how.
- CI has a job for the proofs and the comparison, apart from the others, that passes on `main` within 30 minutes.
- All checks of the repository still pass: `cargo test`, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `scripts/check-fixtures.sh`, `scripts/check-parity.sh`, `scripts/compare.sh`.

## Out of scope

- The Rust code itself, the Lean compiler and the Haskell implementation.
- Lexing, parsing, formatting, and that elaboration keeps the meaning of the source. The model starts at core.
- That inference finds a type where there is one: the model checks the types that are there.
- Messages and places of errors, the command line, dependencies, observability and the language server.
- How long anything takes, and that a program ends.

## Limits

- Work only in this repository. No release, package or announcement.
- Lean at the version of `lean-toolchain`, with no other package, Mathlib included.
- A theorem is not weakened to make it provable, and no hypothesis is added to one, without a line in `ASSUMPTIONS.md` and the agreement of the maintainer.
- Where the code breaks the specification, the code is corrected, with a test in Rust that fails without the correction.
- Commit small steps. `lean/PROGRESS.md` says what is proved, what is next and what is undecided, so that work can resume from it alone.

## Order of work

1. Write core, types, values and evaluation in Lean. Export core programs from Rust, and compare evaluation on the corpus. Nothing is proved before the model evaluates as the code does.
2. Conformance and `cast`.
3. Type soundness for the part without tasks, commands, classes and refinements. Then add each of them.
4. Reach, without function values first, then with them. Then access.
5. Refinements, then secrets.
6. Coverage, faults, CI and the documents.

## Where it is likely to be hard

- **Function values in reach.** What a lambda stored in a value does when called later needs an invariant on values, not only on expressions.
- **Concurrent tasks.** Cancelling one runs its `finally`, which may make uses of its own.
- **Recursion.** Evaluation does not always end, so it is given a bound on its steps, and the theorems hold for every bound.
- **The prover.** Its conditions are text given to Z3. The model needs their meaning, so they are read back or made in Lean too, and compared.

## When to ask

- A theorem is false of the specification itself, and making it true changes what is accepted or what a run does.
- A theorem or an item above cannot be reached after three different approaches.
- A step would go beyond the limits.
