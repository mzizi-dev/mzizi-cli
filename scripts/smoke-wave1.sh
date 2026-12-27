#!/usr/bin/env bash
# Qualify the actual mz executable (or launcher) supplied as the command.
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: bash scripts/smoke-wave1.sh <mz command> [args...]" >&2
  exit 2
fi

fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT
cat > "$fixture/main.mz" <<'MZ'
program main
 import math_helpers
 fn main
   print(math_helpers.double(21))
 end fn main
end program main
MZ
cat > "$fixture/math_helpers.mz" <<'MZ'
module math_helpers
 public fn double(n: int): int
   return n * 2
 end fn double
end module math_helpers
MZ

"$@" check "$fixture/main.mz"
out=$("$@" run "$fixture/main.mz")
[ "$out" = "42" ] || { echo "expected 42 from module program, got '$out'" >&2; exit 1; }

cat > "$fixture/math_helpers.mz" <<'MZ'
module math_helpers
 fn double(n: int): int
   return n * 2
 end fn double
end module math_helpers
MZ

status=0
"$@" run "$fixture/main.mz" > "$fixture/rejected.stdout" 2> "$fixture/rejected.stderr" || status=$?
if [ "$status" -ne 3 ] || [ -s "$fixture/rejected.stdout" ] || ! grep -Fq "declaration is private" "$fixture/rejected.stderr"; then
  echo "private import did not fail as expected (exit $status)" >&2
  cat "$fixture/rejected.stderr" >&2
  exit 1
fi
echo "Wave 1 module smoke passed (public import runs, private import rejected)"
