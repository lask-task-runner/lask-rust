# Build time

How long this implementation takes to build, next to the [reference](https://github.com/lask-task-runner/lask), the Haskell version 0.26.0. Building faster is one of the reasons for the rewrite; [GOAL.md](../GOAL.md) has the limits.

Measured on 2027-01-02 by `scripts/build-time.sh`, one after the other on the same machine: Apple M4 with 10 cores and 16 GB, macOS 27.2.1, Rust 1.101.0, GHC 9.14.2 by Stack 3.11.1.

| Build | Command | Reference | This one | Limit |
|---|---|---:|---:|---:|
| Release, from nothing | `stack build`, `cargo build --release --locked` | 822.2 s | 36.8 s | 411.1 s, half of the reference's |
| Debug, after one line changed in the type checker | `cargo build --locked` | not measured | 1.7 s, 1.5 s, 1.5 s | 15 s |

- From nothing means a fresh clone and no package: the times have the download and the build of every dependency. The compilers and Z3 are there already, and are not in the times.
- The line that is changed is in the body of `unify_or_fail` in `crates/lask-check/src/elaborate/infer.rs`. Each of the three builds has another line there, so the crates that depend on the type checker are built again, and the program is linked.

To measure again, with Stack installed and nothing else running:

```sh
scripts/build-time.sh
```
