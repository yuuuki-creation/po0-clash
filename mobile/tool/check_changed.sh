#!/usr/bin/env bash
set -o pipefail

usage() {
  cat <<'USAGE'
Runs the host checks the test-scope skill asks of a change, for the given files.

usage: tool/check_changed.sh [-- path ...]

Paths are relative to the repository root. Without paths it takes the staged,
unstaged and untracked changes against HEAD. Checks that need cargo, another
platform, a device or CI are listed as "needs cargo:" or "not run:" and do not
fail the run. Exits non-zero when a check that ran failed.
USAGE
}

cd "$(dirname "$0")/.." || exit 2
root="$(pwd -P)"
logical_root="$PWD"

case "${1:-}" in
  -h | --help) usage; exit 0 ;;
  --) shift ;;
esac

package="$(sed -n 's/^name:[[:space:]]*//p' pubspec.yaml 2>/dev/null | head -1)"
workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

files=()
add_file() {
  local file="$1"
  case "$file" in
    "$root"/*) file="${file#"$root"/}" ;;
    "$logical_root"/*) file="${file#"$logical_root"/}" ;;
  esac
  while [ "${file#./}" != "$file" ]; do file="${file#./}"; done
  file="${file%/}"
  [ -n "$file" ] && files+=("$file")
}

if [ $# -gt 0 ]; then
  for arg in "$@"; do add_file "$arg"; done
else
  while IFS= read -r line; do add_file "$line"; done < <(
    { git diff --name-only HEAD; git ls-files --others --exclude-standard; } | sort -u
  )
fi

format_files=()
density_files=()
tests=()
cargo_notes=()
skip_notes=()
plugin_packages=()
analyze=0
lint=0
hooks_test=0
changelog=0
node_scripts=0
setup_hooks=0

contains() {
  local needle="$1" item
  shift
  for item in "$@"; do [ "$item" = "$needle" ] && return 0; done
  return 1
}

add_test() {
  [ -e "$1" ] || return 0
  contains "$1" ${tests[@]+"${tests[@]}"} || tests+=("$1")
}

add_cargo() {
  contains "$1" ${cargo_notes[@]+"${cargo_notes[@]}"} || cargo_notes+=("$1")
}

add_skip() {
  contains "$1" ${skip_notes[@]+"${skip_notes[@]}"} || skip_notes+=("$1")
}

add_plugin() {
  contains "$1" ${plugin_packages[@]+"${plugin_packages[@]}"} || plugin_packages+=("$1")
}

resolves_to() {
  local from="$1" import="$2" target="$3" dir
  dir="$(cd "$(dirname "$from")/$(dirname "$import")" 2>/dev/null && pwd -P)" || return 1
  [ "$dir/$(basename "$import")" = "$root/$target" ]
}

importing_tests() {
  local file="$1" name test import
  name="$(basename "$file")"
  if [ -n "$package" ] && [ "${file#lib/}" != "$file" ]; then
    grep -rlE --include='*_test.dart' "^(import|export) ['\"]package:$package/${file#lib/}['\"]" test 2>/dev/null
  fi
  grep -rlE --include='*_test.dart' "^(import|export) ['\"][^:'\"]*$name['\"]" test 2>/dev/null |
    while IFS= read -r test; do
      grep -oE "^(import|export) ['\"][^:'\"]*$name['\"]" "$test" | sed -E "s/^[a-z]+ ['\"]//; s/['\"]$//" |
        while IFS= read -r import; do
          if resolves_to "$test" "$import" "$file"; then
            echo "$test"
            break
          fi
        done
    done
}

related_tests() {
  local file="$1" stem mirror mirror_dir test
  case "$file" in
    test/*_test.dart) add_test "$file"; return ;;
  esac
  case "$file" in
    lib/*.dart) mirror="test/${file#lib/}" ;;
    tool/*.dart) mirror="test/$file" ;;
  esac
  if [ -n "$mirror" ]; then
    stem="$(basename "$file" .dart)"
    mirror_dir="$(dirname "$mirror")"
    add_test "${mirror%.dart}_test.dart"
    while IFS= read -r test; do add_test "$test"; done < <(
      find test -name "${stem}_test.dart" 2>/dev/null
      [ -d "$mirror_dir" ] && find "$mirror_dir" -maxdepth 1 -name "${stem}_*_test.dart" 2>/dev/null
    )
  fi
  case "$file" in
    *.dart) while IFS= read -r test; do add_test "$test"; done < <(importing_tests "$file") ;;
  esac
  case "$file" in
    lib/* | test/*) ;;
    *) while IFS= read -r test; do add_test "$test"; done < <(
         grep -rlF --include='*_test.dart' -- "$file" test 2>/dev/null
       ) ;;
  esac
}

for file in ${files[@]+"${files[@]}"}; do
  case "$file" in
    concord | concord/*)
      add_cargo "make core-gate, or Concord's own scope (Test Scope in concord/.agents/commands.md) for its sources"
      if [ "$file" = concord ]; then
        add_test test/features/clash_schema_test.dart
        add_test test/core/sent_config_golden_test.dart
        add_test test/core/api
        add_test test/models
        add_skip "dart run tool/generate_concord_tiers.dart: it rewrites generated files; run it after moving the concord pointer"
      fi
      ;;
    plugins/native/rust/*)
      add_cargo "make rust-check, then the root tests that load the library: test/plugins/code_forge test/core/desktop/ipc_native_test.dart"
      ;;
    services/helper/*)
      add_cargo "make rust-check"
      add_skip "cargo test --features windows-service in services/helper: Windows only"
      ;;
    android/core/jni/*)
      add_cargo "make rust-check"
      ;;
    android/*)
      add_skip "Gradle compile and JVM unit tests of the touched android/ modules (Native Component Verification in .agents/commands.md): long builds that load the machine; system callbacks need a device or emulator"
      ;;
    linux/* | macos/* | windows/* | ios/* | plugins/*/linux/* | plugins/*/macos/* | plugins/*/windows/* | plugins/*/android/* | plugins/*/ios/*)
      add_skip "flutter build <platform> --debug for $file: it builds on that platform"
      ;;
    plugins/setup/*)
      setup_hooks=1
      ;;
    plugins/*)
      plugin="${file#plugins/}"
      plugin="${plugin%%/*}"
      [ -f "plugins/$plugin/pubspec.yaml" ] && add_plugin "$plugin"
      add_test "test/plugins/$plugin"
      ;;
    .github/workflows/*)
      add_skip "$file: only a CI run proves a workflow"
      ;;
    .github/scripts/* | .github/ISSUE_TEMPLATE/*)
      node_scripts=1
      ;;
    tool/hooks/*)
      hooks_test=1
      ;;
    changelog.json | CHANGELOG.md)
      changelog=1
      ;;
    site/*)
      add_test test/tool/site_palette_test.dart
      add_test test/tool/site_shapes_test.dart
      ;;
  esac

  case "$file" in
    lib/*.dart | test/*.dart | tool/*.dart | plugins/*.dart) [ -f "$file" ] && format_files+=("$file") ;;
  esac
  case "$file" in
    lib/* | test/* | tool/*.dart | arb/* | assets/* | pubspec.yaml | analysis_options.yaml | lint_options.yaml | l10n.yaml | build.yaml)
      analyze=1
      ;;
  esac
  case "$file" in
    lib/*) lint=1 ;;
  esac
  [ -f "$file" ] && density_files+=("$file")
  case "$file" in
    concord | concord/* | plugins/native/rust/* | services/helper/* | android/*) ;;
    *) related_tests "$file" ;;
  esac
done
[ "$lint" -eq 1 ] && add_test test/lint

names=()
commands=()
results=()
failed=()

run_check() {
  local name="$1" log
  shift
  local shown="$*"
  log="$workdir/${#names[@]}.log"
  local start=$SECONDS
  "$@" >"$log" 2>&1 </dev/null
  local status=$?
  local took=$((SECONDS - start))
  names+=("$name")
  commands+=("$shown")
  if [ "$status" -eq 0 ]; then
    results+=(ok)
    printf 'ok    %-18s %ss\n' "$name" "$took"
  else
    results+=(FAIL)
    failed+=("$name")
    printf 'FAIL  %-18s %ss\n' "$name" "$took"
  fi
}

missing_tool() {
  command -v "$1" >/dev/null 2>&1 && return 1
  add_skip "$2: $1 is not installed"
  return 0
}

deleted_generated() {
  local deleted
  deleted="$(git ls-files --deleted -- 'lib/*/generated/*')"
  [ -z "$deleted" ] && return 0
  echo 'Generated files are missing from the working tree (build_runner --build-filter deletes the ones it skips):'
  echo "$deleted"
  echo 'Restore them with git restore, or rerun dart run build_runner build --delete-conflicting-outputs.'
  return 1
}

plugin_check() {
  local plugin="$1"
  (
    cd "plugins/$plugin" || exit 1
    flutter pub get || exit 1
    flutter analyze --no-fatal-infos || exit 1
    if [ -d test ] && [ -n "$(find test -name '*_test.dart' -print -quit)" ]; then
      flutter test
    fi
  )
}

setup_hooks_check() {
  (cd plugins/setup/setup_hooks && dart analyze && dart test)
}

hook_builds() {
  [ "$(awk -v hook="$1:" '
    $1 == "user_defines:" { defines = 1; next }
    defines && $1 == hook { found = 1; next }
    found { print $2; exit }' pubspec.yaml)" != false ]
}

host_core_key() {
  local arch
  case "$(uname -m)" in
    x86_64 | amd64) arch=x64 ;;
    *) arch=arm64 ;;
  esac
  case "$(uname -s)" in
    Darwin) echo macos ;;
    Linux) echo "linux-$arch" ;;
    *) echo "windows-$arch" ;;
  esac
}

unbuilt_hooks() {
  local key
  key="$(host_core_key)"
  if hook_builds setup && { [ ! -f "libclash/$key/current" ] || [ ! -d concord/target ]; }; then
    echo "the Concord Core (libclash/$key/current, concord/target)"
  fi
  if hook_builds native && [ ! -d plugins/native/rust/target ]; then
    echo 'the native library (plugins/native/rust/target)'
  fi
}

echo "check_changed: ${#files[@]} changed file(s)"

run_check generated-files deleted_generated

if [ ${#format_files[@]} -gt 0 ] && ! missing_tool dart format; then
  run_check format dart format --output=none --set-exit-if-changed "${format_files[@]}"
fi
if [ ${#density_files[@]} -gt 0 ] && ! missing_tool make comment-density; then
  run_check comment-density make --no-print-directory comment-density "FILES=${density_files[*]}"
fi
if [ "$hooks_test" -eq 1 ] && ! missing_tool make hooks-test; then
  run_check hooks-test make --no-print-directory hooks-test
fi
if [ "$changelog" -eq 1 ] && ! missing_tool make changelog-verify; then
  run_check changelog-verify make --no-print-directory changelog-verify
fi
if [ "$node_scripts" -eq 1 ] && ! missing_tool node 'node --test .github/scripts/'; then
  run_check github-scripts node --test .github/scripts/
fi
if [ "$setup_hooks" -eq 1 ] && ! missing_tool dart 'setup_hooks analyze and test'; then
  run_check setup-hooks setup_hooks_check
fi
if [ "$analyze" -eq 1 ] && ! missing_tool flutter analyze; then
  run_check analyze flutter analyze --no-fatal-infos
fi
for plugin in ${plugin_packages[@]+"${plugin_packages[@]}"}; do
  missing_tool flutter "plugins/$plugin analyze" || run_check "plugin-$plugin" plugin_check "$plugin"
done
if [ ${#tests[@]} -gt 0 ] && ! missing_tool flutter tests; then
  unbuilt="$(unbuilt_hooks | paste -sd ';' - | sed 's/;/ and /g')"
  if [ -n "$unbuilt" ]; then
    add_skip "tests ${tests[*]}: this tree has no build of $unbuilt to reuse, so the build hooks would compile it with cargo first; build it once, or turn the hook off for a Dart-only run (A Worktree Without the Concord Build in the test-scope skill)"
  else
    run_check tests dart run tool/test.dart "${tests[@]}" -- --reporter failures-only
  fi
fi

for note in ${cargo_notes[@]+"${cargo_notes[@]}"}; do echo "needs cargo: $note"; done
for note in ${skip_notes[@]+"${skip_notes[@]}"}; do echo "not run: $note"; done

[ ${#failed[@]} -eq 0 ] && {
  echo "check_changed: ${#names[@]} check(s) passed"
  exit 0
}

tail_lines=$((60 / ${#failed[@]}))
[ "$tail_lines" -lt 15 ] && tail_lines=15
for i in "${!names[@]}"; do
  [ "${results[$i]}" = FAIL ] || continue
  echo
  echo "---- FAIL ${names[$i]}: ${commands[$i]}"
  tail -n "$tail_lines" "$workdir/$i.log"
done
echo
echo "check_changed: ${#failed[@]} of ${#names[@]} check(s) failed: ${failed[*]}"
exit 1
