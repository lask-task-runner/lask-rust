# Differences from the reference

What this implementation does differently from [lask](https://github.com/lask-task-runner/lask) 0.26.0, apart from the Haskell API, which it does not have ([GOAL.md](GOAL.md)).

## Waiting for agreement

None.

## Agreed

- **A component that only the second constraint bounds is not implied** (spec 10.11, Implication). The reference has `within { runs: ["container"] }` imply `within { files: "rw" }`, and advises with `W-WITHIN-REDUNDANT` that the second adds nothing. It does add something: it refuses a container whose `base_access` is computed, with `E-TYPE-WITHIN-UNPROVEN`. The same holds of `volumes: true` and `inbound: true`. Here the second is not called redundant; where the two are written together the first is, since a bound on `files` admits containers alone. What is accepted, and every error, is the same. The reference is corrected after 0.26.0, and this entry goes when the version it is compared with has that.

## Wording

The words of a message are not a difference where neither the specification nor a test fixes them. `scripts/compare.sh` counts them and writes them to `target/compare/wording.txt`. They are of three kinds:

- what the parser expected at a syntax error, which the two name in other groups;
- why a file could not be read or written, in the words of the operating system;
- why a text is no JSON, which has the line and the column here.

A program that catches such an error has these words in `message`. Its code, its place and the exit code are the same.
