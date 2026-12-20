#!/usr/bin/env bash
# Runs every Rust test target and fails if any test fails, is ignored or
# filtered out, if an expected test target didn't run, or if fewer tests ran
# than MIN_TESTS. This stops coverage disappearing while CI stays green.
set -euo pipefail

cd "$(dirname "$0")/.."

MIN_TESTS="${MIN_TESTS:-40}"
REQUIRED_TARGETS=("src/lib.rs" "src/main.rs" "tests/cli.rs" "tests/adapters.rs")
output="${TEST_OUTPUT:-target/test-output.txt}"
mkdir -p "$(dirname "$output")"

# Committed markers that silently skip or stub tests.
if grep -rnE '#\[ignore|todo!\(|unimplemented!\(|#\[should_panic\]' src tests; then
  echo "check-tests: remove the ignored, placeholder or unchecked should_panic test above" >&2
  exit 1
fi

cargo test --locked --all-targets --color never "$@" 2>&1 | tee "$output"

for target in "${REQUIRED_TARGETS[@]}"; do
  if ! grep -q "Running .*${target}" "$output"; then
    echo "check-tests: test target ${target} did not run" >&2
    exit 1
  fi
done

awk -v min="$MIN_TESTS" '
  /^test result:/ {
    results++
    for (i = 1; i <= NF; i++) {
      n = $(i - 1) + 0
      if ($i ~ /^passed;?$/) passed += n
      if ($i ~ /^failed;?$/) failed += n
      if ($i ~ /^ignored;?$/) ignored += n
      if ($i == "filtered") filtered += n
    }
  }
  END {
    printf "check-tests: %d passed, %d failed, %d ignored, %d filtered out across %d targets (minimum %d)\n",
      passed, failed, ignored, filtered, results, min
    if (results == 0) { print "check-tests: no test results found" > "/dev/stderr"; exit 1 }
    if (failed || ignored || filtered) { print "check-tests: every test must run and pass" > "/dev/stderr"; exit 1 }
    if (passed < min) { print "check-tests: fewer tests ran than MIN_TESTS; tests went missing" > "/dev/stderr"; exit 1 }
  }
' "$output"
