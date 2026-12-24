#!/usr/bin/env bash

set -euo pipefail

message_file="${1:?commit message file is required}"

# The subject and the body have to be cut from the same text, or they overlap:
# `git commit --cleanup=verbatim` and hook-written templates both leave blank
# lines above the subject, and a body taken as "everything from line two" then
# contains the subject itself — enough for the trailer checks below to read the
# subject as a footer.
# `git commit --verbose` appends the diff below a scissors line.
cleaned="$(sed '/^# -* >8 -*$/,$d' "$message_file" | grep -v '^#' | sed '/[^[:space:]]/,$!d' || true)"

subject="$(head -n 1 <<<"$cleaned")"

if [[ -z "$subject" ]]; then
  echo 'Commit message is empty.' >&2
  exit 1
fi

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

while IFS= read -r marker; do
  marker="${marker%$'\r'}"
  [[ -z "$marker" || "$marker" == \#* ]] && continue
  if grep -qiF -e "$marker" <<<"$cleaned"; then
    echo 'Commit messages must omit third-party module names (.agents/rules.md).' >&2
    echo 'Describe the behaviour instead.' >&2
    exit 1
  fi
done <"$script_dir/mitm_markers.txt"

reserved_host='(^|\.)(test|example|invalid|localhost|local)$|(^|\.)example\.(com|net|org)$|^127(\.[0-9]+){3}$|^::1$'
github_raw='^/[^/]+/[^/]+/raw(/|$)'
# A script line, an install link or an escaped string goes on after the file name.
module_file='\.(sgmodule|plugin|snippet|conf|stoverride|js)($|[],&;)\])'
# The authority ends at `/` or at a character no host name holds.
past_host='[],&;)/]*'

listed_link() {
  local prefix
  while read -r prefix _; do
    prefix="${prefix%$'\r'}"
    [[ -n "$prefix" && "$prefix" != \#* && "$1" == "$prefix"* ]] && return 0
  done <"$script_dir/mitm_links.txt"
  return 1
}

module_link() {
  local rest bracketed='' name authority host location
  rest="$(tr '[:upper:]' '[:lower:]' <<<"${1#*://}")"
  rest="${rest%%[?#]*}"
  if [[ "$rest" == \[*\]* ]]; then
    bracketed="${rest%%\]*}]"
    rest="${rest#*\]}"
  fi
  name="${rest%%$past_host}"
  authority="$bracketed$name"
  location="${rest#"$name"}"
  [[ "$location" == /* ]] || location=''
  host="${authority##*@}"
  # A URL written as a pattern, `a\.test`.
  host="${host//\\/}"
  if [[ "$host" == \[* ]]; then
    host="${host#\[}"
    host="${host%%\]*}"
  else
    host="${host%%:*}"
  fi
  host="${host%.}"
  [[ "$host" == raw.githubusercontent.com ]] && return 0
  [[ "$host" == github.com || "$host" == www.github.com ]] &&
    [[ "$location" =~ $github_raw ]] && return 0
  [[ "$location" =~ $module_file && ! "$host" =~ $reserved_host ]]
}

urls="$(LC_ALL=C grep -oiE 'https?://[]A-Za-z0-9._~:/?#@!$&()*+,;=%{}\[-]+' <<<"$cleaned" || true)"
nested_url='[Hh][Tt][Tt][Pp][Ss]?://.*$'

while IFS= read -r url; do
  while [[ -n "$url" ]]; do
    link="$url"
    while [[ "$link" == *[].,\;:!?*\)}] ]]; do link="${link%?}"; done
    if module_link "$link" && ! listed_link "$link"; then
      echo "The message links a module or script. Remove the link or list an official reference in tool/hooks/mitm_links.txt." >&2
      exit 1
    fi
    if [[ "${url#*://}" =~ $nested_url ]]; then url="${BASH_REMATCH[0]}"; else url=''; fi
  done
done <<<"$urls"

if [[ "$subject" =~ ^(Merge|Revert)[[:space:]] ]]; then
  exit 0
fi

if [[ "$subject" =~ ^(fixup|squash)! ]]; then
  exit 0
fi

types='feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert'

if [[ ! "$subject" =~ ^($types)(\([a-z0-9,./_-]+\))?!?:[[:space:]].+ ]]; then
  cat >&2 <<EOF
Commit subject does not follow Conventional Commits.

Expected: <type>[(scope)][!]: <description>
Types:    ${types//|/, }
Examples:
  perf(views): stop redoing per-frame work in build
  refactor(tray): replace the tray_manager fork with a first-party plugin
  fix(core,android)!: keep failures visible and lifecycle results honest
EOF
  exit 1
fi

if [[ ${#subject} -gt 100 ]]; then
  echo "Keep the commit subject within 100 characters." >&2
  exit 1
fi

description="${subject#*: }"

first_word="${description%% *}"
first_word="${first_word%%[^[:alnum:]]*}"

if [[ "$first_word" =~ ^[A-Z][a-z]+$ ]]; then
  echo "Commit description should start in lower case." >&2
  echo 'Identifiers and acronyms keep their own casing, for example AppBar or DNS.' >&2
  exit 1
fi

if [[ "$description" =~ \.$ ]]; then
  echo "Commit description should not end with a period." >&2
  exit 1
fi

# Changelog trailers. `tool/changelog.dart` reads these to build the user facing
# changelog; the subject is only a fallback.
body="$(tail -n +2 <<<"$cleaned")"
groups='breaking|feat|fix|perf|revert'

while IFS= read -r line; do
  if [[ "$line" =~ ^Changelog-([A-Za-z0-9-]+): ]]; then
    key="${BASH_REMATCH[1]}"
    if [[ "$key" != 'Type' ]]; then
      echo "Unknown changelog trailer." >&2
      echo "The changelog is English only; Changelog-Type is the only" >&2
      echo "suffixed trailer. Do not add translations to commit messages." >&2
      exit 1
    fi
    value="${line#*: }"
    if [[ ! "$value" =~ ^($groups)$ ]]; then
      echo "Unknown Changelog-Type." >&2
      echo "Expected one of: ${groups//|/, }" >&2
      exit 1
    fi
  fi
  if [[ "$line" =~ ^Breaking-([A-Za-z0-9-]+): ]]; then
    echo "Unknown breaking trailer." >&2
    echo "The changelog is English only; use BREAKING CHANGE: alone." >&2
    exit 1
  fi
done <<<"$body"

agents='anthropic|claude|codex|copilot|cursor|devin|gemini|openai|\[bot\]'

if grep -qiE "^Co-authored-by:.*($agents)" <<<"$body"; then
  cat >&2 <<'EOF'
Do not credit a coding agent in a Co-authored-by trailer.

The history records who owns the change, not which tool typed it. Human
co-authors are still fine.
EOF
  exit 1
fi

if [[ "$subject" =~ ^($types)(\([a-z0-9,./_-]+\))?!: ]] &&
  ! grep -qE '^BREAKING[ -]CHANGE:' <<<"$body"; then
  cat >&2 <<'EOF'
A breaking commit needs a BREAKING CHANGE footer describing what breaks:

  feat(backup)!: new archive layout

  BREAKING CHANGE: Archives from 0.8.95 and earlier need re-import
EOF
  exit 1
fi

type="${subject%%[(:!]*}"

if [[ "$type" =~ ^(feat|fix|perf)$ ]] && ! grep -qE '^Changelog:' <<<"$body"; then
  cat >&2 <<EOF
Note: no "Changelog:" trailer, so the changelog will reuse this subject.

  Changelog: The dashboard now shows the current connection status.
EOF
fi
