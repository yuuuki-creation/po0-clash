#!/usr/bin/env bash

set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
checker="$script_dir/commit_msg.sh"
temp_dir="$(mktemp -d)"
trap 'rm -rf "$temp_dir"' EXIT

message_file="$temp_dir/COMMIT_EDITMSG"
failures=0
subject='fix(core): keep the socket alive'

run() {
  printf '%s\n' "$@" >"$message_file"
  set +e
  bash "$checker" "$message_file" >"$temp_dir/out" 2>"$temp_dir/err"
  local status=$?
  set -e
  if grep -Eq 'user:pass|token=|private-value' "$temp_dir/err" "$temp_dir/out"; then
    echo 'FAIL: a hook diagnostic echoed private input' >&2
    failures=$((failures + 1))
  fi
  return $status
}

expect_pass() {
  local name="$1"
  shift
  if run "$@"; then
    return
  fi
  echo "FAIL: $name should be accepted" >&2
  cat "$temp_dir/err" >&2
  failures=$((failures + 1))
}

expect_fail() {
  local name="$1"
  local needle="$2"
  shift 2
  if run "$@"; then
    echo "FAIL: $name should be rejected" >&2
    failures=$((failures + 1))
    return
  fi
  if ! grep -q "$needle" "$temp_dir/err"; then
    echo "FAIL: $name did not explain the problem ($needle)" >&2
    cat "$temp_dir/err" >&2
    failures=$((failures + 1))
  fi
}

expect_stderr() {
  local name="$1"
  local needle="$2"
  shift 2
  expect_pass "$name" "$@"
  if ! grep -q "$needle" "$temp_dir/err"; then
    echo "FAIL: $name should have warned about $needle" >&2
    failures=$((failures + 1))
  fi
}

expect_pass 'a conventional subject' "$subject"
# A message left uncleaned starts with blank lines, and the subject then sits
# below line one. Cutting the body from line two would put the subject in it.
expect_fail 'a leading blank line does not hide a bad trailer' \
  'Unknown changelog trailer' '' "$subject" '' 'Changelog-de: nope'
expect_pass 'a leading blank line still finds the subject' '' "$subject"
expect_pass 'a merge subject' 'Merge branch main into dev'
expect_pass 'a fixup subject' "fixup! $subject"
expect_pass 'a changelog trailer' \
  'feat(profiles): support override scripts' \
  '' \
  'Changelog: Per-profile override scripts'
expect_pass 'a breaking commit with its footer' \
  'feat(backup)!: new archive layout' \
  '' \
  'BREAKING CHANGE: Archives from 0.8.95 and earlier need re-import'
expect_pass 'a changelog type override' \
  'refactor(tray): replace the fork' \
  '' \
  'Changelog: Rebuilt tray' \
  'Changelog-Type: perf'

expect_fail 'an empty message' 'empty' ''
expect_fail 'a non conventional subject' 'Conventional Commits' 'Optimize core service'
expect_fail 'an upper case description' 'lower case' 'fix(core): Keep the socket alive'
expect_pass 'a camel case identifier' 'fix(ui): AppBar text is truncated'
expect_pass 'an acronym' 'fix(core): DNS leaks after wake'
expect_fail 'an upper case first word before punctuation' 'lower case' \
  'fix(core): Keep, or drop, the socket'
expect_fail 'a trailing period' 'period' "$subject."
expect_fail 'a changelog translation trailer' 'Unknown changelog trailer' \
  'feat: x' '' 'Changelog-zh-CN: 新功能'
expect_fail 'an unknown changelog trailer' 'Unknown changelog trailer' \
  'feat: x' '' 'Changelog-de: Neu'
expect_fail 'a breaking translation trailer' 'Unknown breaking trailer' \
  'feat: x' '' 'Breaking-zh-CN: 变更'
expect_fail 'an unknown changelog type' 'Changelog-Type' \
  'chore: x' '' 'Changelog: X' 'Changelog-Type: docs'
expect_fail 'a breaking marker with no footer' 'BREAKING CHANGE' \
  'feat(core)!: drop the legacy socket'
for trailer in \
  'co-authored-by: Devin <devin@example.com>' \
  'Co-authored-by: Review Helper <helper@openai.com>' \
  'Co-authored-by: Cursor Agent <cursoragent@cursor.com>' \
  'Co-authored-by: github-actions[bot] <41898282+github-actions[bot]@users.noreply.github.com>'; do
  expect_fail "an agent co-author ($trailer)" 'coding agent' \
    "$subject" '' "$trailer"
done
expect_pass 'a human co-author' \
  "$subject" '' 'Co-authored-by: Jane Doe <jane.doe@example.com>'

markers=0
while IFS= read -r marker; do
  [[ -z "$marker" || "$marker" == \#* ]] && continue
  markers=$((markers + 1))
  expect_fail "a module mark ($marker)" 'third-party module' \
    "$subject" '' "Seen with a $marker sample."
done <"$script_dir/mitm_markers.txt"
if ((markers == 0)); then
  echo 'FAIL: mitm_markers.txt lists no mark' >&2
  failures=$((failures + 1))
fi
marker="$(grep -v '^#' "$script_dir/mitm_markers.txt" | head -n 1)"
expect_fail 'a module mark in other case in a subject' 'third-party module' \
  "fix(mitm): read the $(tr '[:lower:]' '[:upper:]' <<<"$marker") header"
expect_fail 'a module mark in a revert' 'third-party module' \
  'Revert "fix(mitm): x"' '' "$marker"
expect_pass 'a module mark only in the verbose diff' \
  "$subject" '' '# ------------------------ >8 ------------------------' "+$marker"

mkdir "$temp_dir/crlf"
cp "$checker" "$temp_dir/crlf/"
for list in mitm_markers.txt mitm_links.txt; do
  awk '{printf "%s\r\n", $0}' "$script_dir/$list" >"$temp_dir/crlf/$list"
done
checker="$temp_dir/crlf/commit_msg.sh"
expect_fail 'a module mark with the lists checked out as CRLF' 'third-party module' \
  "$subject" '' "$marker"
checker="$script_dir/commit_msg.sh"

expect_fail 'a private script link' 'links a module' "$subject" '' \
  'https://user:pass@real.io/x.js?token=private-value'
private='https://user:pass@a.test/sub?token=private-value'
expect_fail 'private subject' 'Conventional Commits' "Update $private"
expect_fail 'private long subject' '100' "fix: $private $private $private"
expect_fail 'private capitalized description' 'lower case' "fix: Update $private"
expect_fail 'private trailing period' 'period' "fix: update $private."
expect_fail 'private changelog type' 'Changelog-Type' "$subject" '' "Changelog-Type: $private"
expect_fail 'private changelog key' 'Unknown changelog trailer' "$subject" '' "Changelog-private-value: $private"
expect_fail 'private breaking key' 'Unknown breaking trailer' "$subject" '' "Breaking-private-value: $private"
expect_fail 'private module mark' 'third-party module' "$subject" '' "$marker $private"
if grep -Fiq -e "$marker" "$temp_dir/err" "$temp_dir/out"; then
  echo 'FAIL: a hook diagnostic echoed the module mark' >&2
  failures=$((failures + 1))
fi
expect_fail 'private agent trailer' 'coding agent' "$subject" '' "Co-authored-by: Devin $private"
expect_fail 'private breaking subject' 'BREAKING CHANGE' "feat!: update $private"
expect_stderr 'private fallback' 'Changelog:' "fix: update $private"

for link in \
  'https://real.io/a/x.sgmodule' \
  'https://real.io/x.plugin?v=2' \
  'http://real.io/x.snippet#top' \
  'https://real.io/x.conf' \
  'https://real.io/X.StOverride' \
  'https://real.io:8443/x.js' \
  'https://real.io:abc/x.js' \
  'https://real.io:{port}/x.js' \
  'https://raw.githubusercontent.com/someone/repo/main/x' \
  'https://raw.githubusercontent.com./someone/repo/main/x' \
  'https://github.com/someone/repo/raw/main/x'; do
  for line in \
    "$link" \
    "[x]($link)." \
    "装 <$link>，或 surge:///install-module?url=$link" \
    "https://a.test/add?url=$link"; do
    expect_fail "a module link ($line)" 'links a module' "$subject" '' "$line"
  done
done
for line in \
  'script-path=https://real.io/x.js,requires-body=true' \
  'surge:///install-module?url=https://real.io/x.sgmodule&name=a' \
  '[https://real.io/x.sgmodule](https://a.test/p)' \
  'https://real.io/x.js;a' \
  'https://real.io/x.js)and' \
  '"script-path=https://real.io/x.js\n"' \
  '\"https://real.io/x.js\"' \
  'https://real\.io/x\.js' \
  'https://real\.io/x.js'; do
  expect_fail "a module link followed by text ($line)" 'links a module' \
    "$subject" '' "$line"
done
for link in \
  'https://a.test/x.sgmodule' \
  'https://a.test./x.js' \
  'pattern=https://a\.test,script-path=https://cdn.test/s.js' \
  'pattern=https://example\.com/b,script-path=https://example.com/s.js' \
  '[https://a.test](https://a.test/x.js)' \
  'https://real.io,https://a.test/x.js' \
  'https://cdn.example.com/s.js' \
  'http://127.0.0.1:1/s.js' \
  'http://[::1]:8/s.js' \
  'https://real.io/manual.html' \
  'https://real.io/x.json' \
  'https://real.io/a.js/readme' \
  'https://real.conf' \
  'https://github.com/someone/repo' \
  'https://github.com/someone/repo/blob/main/raw/x' \
  'https://raw.githubusercontent.com/crossutility/Quantumult-X/master/sample.conf' \
  'https://github.com/crossutility/Quantumult-X/raw/master/sample.conf' \
  'https://manual.nssurge.com/scripting/sample.js'; do
  expect_pass "a link that names no module ($link)" "$subject" '' "See $link."
done

expect_stderr 'a user facing commit without a trailer' 'Changelog:' \
  'feat(profiles): support override scripts'

if ((failures > 0)); then
  echo "$failures check(s) failed" >&2
  exit 1
fi

echo 'commit_msg.sh behaves as documented.'
