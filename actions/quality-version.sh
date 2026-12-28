#!/usr/bin/env bash
# Resolves the Quality release that a composite action installs.
#
#   bash quality-version.sh REQUESTED_VERSION VERSION_FILE
#
# A non-empty REQUESTED_VERSION names the release and may keep one leading v. Otherwise
# VERSION_FILE is read the way the CLI reads .quality-version: one leading byte order mark is
# removed, Unicode whitespace is trimmed from both ends, and the rest must be a semantic version
# without a v prefix or leading zeros whose numbers fit in 64 bits. The release is printed
# without a v prefix; errors go to standard error as workflow annotations.
#
# This file must keep working with bash 3.2 (macOS) as well as the bash on GitHub runners.

set -u
# Compare and trim bytes, whatever locale the runner sets.
LC_ALL=C
export LC_ALL

quality_version_pattern='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-(0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)(\.(0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'
quality_version_u64_max=18446744073709551615

# The UTF-8 encodings of the characters Rust's str::trim removes.
quality_version_whitespace=(
  $'\t' $'\n' $'\v' $'\f' $'\r' ' '
  $'\xc2\x85' $'\xc2\xa0' $'\xe1\x9a\x80'
  $'\xe2\x80\x80' $'\xe2\x80\x81' $'\xe2\x80\x82' $'\xe2\x80\x83' $'\xe2\x80\x84' $'\xe2\x80\x85'
  $'\xe2\x80\x86' $'\xe2\x80\x87' $'\xe2\x80\x88' $'\xe2\x80\x89' $'\xe2\x80\x8a'
  $'\xe2\x80\xa8' $'\xe2\x80\xa9' $'\xe2\x80\xaf' $'\xe2\x81\x9f' $'\xe3\x80\x80'
)

# Escapes text for one workflow command line, so file contents cannot add commands.
quality_version_escape() {
  local text="$1"
  text="${text//"%"/%25}"
  text="${text//$'\r'/%0D}"
  text="${text//$'\n'/%0A}"
  printf '%s' "$text"
}

quality_version_fail() {
  printf '::error::%s\n' "$1" >&2
  exit 1
}

# Whether a decimal number without leading zeros fits in an unsigned 64-bit integer.
quality_version_fits() {
  local number="$1" max="$quality_version_u64_max"
  if [ "${#number}" -ne "${#max}" ]; then
    [ "${#number}" -lt "${#max}" ]
    return
  fi
  # Equal lengths of digits order the same way as their values.
  [[ ! "v$number" > "v$max" ]]
}

# Succeeds for a release, returns 1 when the text is not one and 2 when a number is too large.
quality_version_valid() {
  local major minor patch
  [[ "$1" =~ $quality_version_pattern ]] || return 1
  major="${BASH_REMATCH[1]}"
  minor="${BASH_REMATCH[2]}"
  patch="${BASH_REMATCH[3]}"
  quality_version_fits "$major" && quality_version_fits "$minor" && quality_version_fits "$patch" || return 2
}

# Prints the reason a version is refused after the subject that names it.
quality_version_refuse() {
  local subject="$1" version="$2" reason="$3" status="$4"
  if [ "$status" -eq 2 ]; then
    reason="with major, minor and patch numbers no larger than $quality_version_u64_max"
  fi
  quality_version_fail "$subject must name one release $reason, such as 5.0.0 or 5.0.0-rc.1, not '$(quality_version_escape "$version")'."
}

quality_version_trimmed=""
quality_version_trim() {
  local text="$1" previous space
  while :; do
    previous="$text"
    for space in "${quality_version_whitespace[@]}"; do
      text="${text#"$space"}"
      text="${text%"$space"}"
    done
    [ "$text" = "$previous" ] && break
  done
  quality_version_trimmed="$text"
}

requested="${1-}"
file="${2:-.quality-version}"

if [ -n "$requested" ]; then
  # The input accepts a release tag, so it may keep its v prefix.
  version="${requested#v}"
  status=0
  quality_version_valid "$version" || status=$?
  if [ "$status" -ne 0 ]; then
    quality_version_refuse "The Quality version" "$version" "without leading zeros" "$status"
  fi
  printf '%s\n' "$version"
  exit 0
fi

shown="$(quality_version_escape "$file")"
if [ ! -f "$file" ]; then
  quality_version_fail "$shown does not exist; create it with the release, such as 5.0.0, or set the version input."
fi
if [ ! -r "$file" ]; then
  quality_version_fail "Could not read $shown."
fi
content=""
# read stops at the first NUL byte and succeeds only when it finds one. Rust does not trim NUL,
# so such a file never names a release.
if IFS= read -r -d '' content < "$file"; then
  quality_version_fail "$shown must contain only the release, such as 5.0.0."
fi
bom=$'\xef\xbb\xbf'
content="${content#"$bom"}"
quality_version_trim "$content"
version="$quality_version_trimmed"
if [ -z "$version" ]; then
  quality_version_fail "$shown is empty; write a version such as 5.0.0."
fi
status=0
quality_version_valid "$version" || status=$?
if [ "$status" -ne 0 ]; then
  quality_version_refuse "$shown" "$version" "without a v prefix or leading zeros" "$status"
fi
printf '%s\n' "$version"
