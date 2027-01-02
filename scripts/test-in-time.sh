#!/usr/bin/env bash
# Runs all tests, as CI does, and begins again when they take too long.
#
#   scripts/test-in-time.sh LOG
#
# The properties of the prover ask Z3 about programs made at random. What
# Z3 may do is bounded by its own count of its work (doc/spec.md, 4.7),
# which leaves out the multiplication of large numbers: once in many runs
# it gets numbers of so many digits that one question takes an hour. Such
# a run says nothing of the tests, and the next one asks other questions.
#
# Only a run that is out of time is begun again. One with a test that
# fails has failed, and every test has to pass in one and the same run.
set -euo pipefail
cd "$(dirname "$0")/.."
log=$1
minutes=25

for attempt in 1 2 3; do
  code=0
  python3 - "$minutes" "$log" cargo test --workspace --no-fail-fast <<'PY' || code=$?
import os, signal, subprocess, sys, threading

minutes, log, command = int(sys.argv[1]), sys.argv[2], sys.argv[3:]
# In a session of its own, so that the tests it runs end with it.
run = subprocess.Popen(
    command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT, start_new_session=True,
)
late = threading.Event()

def stop():
    late.set()
    os.killpg(run.pid, signal.SIGKILL)

timer = threading.Timer(minutes * 60, stop)
timer.start()
failed = False
with open(log, "wb") as out:
    for line in run.stdout:
        failed = failed or b" ... FAILED" in line
        for to in (out, sys.stdout.buffer):
            to.write(line)
            to.flush()
code = run.wait()
timer.cancel()
# A test that failed before the time was up is a failure all the same.
sys.exit(1 if failed else 124 if late.is_set() else min(abs(code), 101))
PY
  [[ $code == 124 ]] || exit "$code"
  echo "attempt $attempt was not done within $minutes minutes" >&2
done
exit 1
