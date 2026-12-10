#!/bin/sh
set -eu

case "${1:-target/debug/shardstencil}" in
    /*) bin="${1}" ;;
    *) bin="$PWD/${1:-target/debug/shardstencil}" ;;
esac
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
"$bin" sample "$tmp/old.txt" --version 1
"$bin" pack "$tmp/old.txt" "$tmp/old.ssw" --version 1
"$bin" convert "$tmp/old.ssw" "$tmp/modern.ssw" --version 2
"$bin" compare "$tmp/old.ssw" "$tmp/modern.ssw" | grep -F 'differences=0 rejected=0'
"$bin" audit "$tmp/modern.ssw" --layout --page-bytes 5 --meter | grep -F 'checked healthy=4 rejected=0 rows=7'
"$bin" export "$tmp/modern.ssw" --tree 30 --rows 1:4 --channels 2 --display 0 > "$tmp/rows.csv"
grep -E '^30,1,2,[0-9]+,-25,-2,41$' "$tmp/rows.csv"
grep -E '^30,2,2,[0-9]+,-15,-2,41$' "$tmp/rows.csv"
grep -E '^30,3,2,[0-9]+,25,2,41$' "$tmp/rows.csv"
"$bin" unpack "$tmp/modern.ssw" "$tmp/roundtrip.txt"
"$bin" pack "$tmp/roundtrip.txt" "$tmp/roundtrip.ssw"
cmp "$tmp/modern.ssw" "$tmp/roundtrip.ssw"
# Paged archive with tiny pages: every measurement must survive with the same
# exact tuples, and the group-30 word offsets (first group) are unchanged.
"$bin" pack "$tmp/roundtrip.txt" "$tmp/paged.ssw" --page-size 5
"$bin" audit "$tmp/paged.ssw" | grep -F 'checked healthy=4 rejected=0 rows=7'
"$bin" compare "$tmp/modern.ssw" "$tmp/paged.ssw" --mode measurement | grep -F 'differences=0 rejected=0'
"$bin" export "$tmp/paged.ssw" --tree 30 --rows 1:4 --channels 2 --display 0 > "$tmp/paged-rows.csv"
grep -E '^30,1,2,[0-9]+,-25,-2,41$' "$tmp/paged-rows.csv"
grep -E '^30,2,2,[0-9]+,-15,-2,41$' "$tmp/paged-rows.csv"
grep -E '^30,3,2,[0-9]+,25,2,41$' "$tmp/paged-rows.csv"
"$bin" slice "$tmp/modern.ssw" "$tmp/child.ssw" --group 12 --rows 1:2 --channels 8
"$bin" audit "$tmp/child.ssw" | grep -F 'checked healthy=2 rejected=0 rows=1'
"$bin" locate "$tmp/child.ssw" --group 12 --row 0 --channel 8 | grep -F 'kind=u16 raw=65407 value=6540.7'
"$bin" profile "$tmp/child.ssw" "$tmp/profile.txt"
"$bin" reprofile "$tmp/child.ssw" "$tmp/profile.txt" "$tmp/profiled.ssw"
cmp "$tmp/child.ssw" "$tmp/profiled.ssw"
