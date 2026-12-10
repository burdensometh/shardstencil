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
"$bin" slice "$tmp/modern.ssw" "$tmp/child.ssw" --group 12 --rows 1:2 --channels 8
"$bin" audit "$tmp/child.ssw" | grep -F 'checked healthy=2 rejected=0 rows=1'
"$bin" locate "$tmp/child.ssw" --group 12 --row 0 --channel 8 | grep -F 'kind=u16 raw=65407 value=6540.7'
"$bin" profile "$tmp/child.ssw" "$tmp/profile.txt"
"$bin" reprofile "$tmp/child.ssw" "$tmp/profile.txt" "$tmp/profiled.ssw"
cmp "$tmp/child.ssw" "$tmp/profiled.ssw"

# Per-channel byte order: one channel line supports an omitted/inherit token,
# explicit big-endian and explicit little-endian, even inside one group.
cat > "$tmp/order.txt" <<'EOF'
shardtext 2
group 40 - le
channel 2 i24 1 0 0 11
channel 9 i24 1 0 0 12 be
channel 8 u64 1 0 0 13 be
data
row -8388608 -8388608 18446744073709551615
row 1 -1 72623859790382856
end
group 41 - be
channel 3 i16 1 0 0 14 le
data
row -32768
row 32767
end
group 77 - be
channel 3 u24 1 0 0 7
data
row 14593470
end
EOF
"$bin" pack "$tmp/order.txt" "$tmp/order.ssw"
"$bin" export "$tmp/order.ssw" --group 40 --page-bytes 1 --format jsonl --meter \
    > "$tmp/order.jsonl" 2> "$tmp/order.meter"
grep -F '"channel":2,"offset":168,"raw":"-8388608"' "$tmp/order.jsonl"
grep -F '"channel":9,"offset":171,"raw":"-8388608"' "$tmp/order.jsonl"
grep -F '"channel":8,"offset":174,"raw":"18446744073709551615"' "$tmp/order.jsonl"
grep -F '"channel":8,"offset":188,"raw":"72623859790382856"' "$tmp/order.jsonl"
grep -F 'largest-read=1' "$tmp/order.meter"
"$bin" locate "$tmp/order.ssw" --group 40 --row 0 --channel 2 --detail \
    > "$tmp/loc40-2.txt"
grep -F 'order=le kind=i24 raw=-8388608' "$tmp/loc40-2.txt"
grep -F 'bytes=000080' "$tmp/loc40-2.txt"
"$bin" locate "$tmp/order.ssw" --group 40 --row 0 --channel 9 --detail \
    > "$tmp/loc40-9.txt"
grep -F 'order=be kind=i24 raw=-8388608' "$tmp/loc40-9.txt"
grep -F 'bytes=800000' "$tmp/loc40-9.txt"
"$bin" locate "$tmp/order.ssw" --group 41 --row 0 --channel 3 --detail \
    > "$tmp/loc41-3.txt"
grep -F 'order=le kind=i16 raw=-32768' "$tmp/loc41-3.txt"
grep -F 'bytes=0080' "$tmp/loc41-3.txt"
"$bin" unpack "$tmp/order.ssw" "$tmp/order.rt.txt"
grep -F 'channel 9 i24 1 0 0 12 be' "$tmp/order.rt.txt"
grep -F 'channel 3 i16 1 0 0 14 le' "$tmp/order.rt.txt"
"$bin" pack "$tmp/order.rt.txt" "$tmp/order.rt.ssw"
cmp "$tmp/order.ssw" "$tmp/order.rt.ssw"

# An illegal channel order code is diagnosed at descriptor byte 111 (group 40
# channel index 1, order byte at start 40 + 32 header + 32 descriptor + 7).
# Only group 40 is rejected; the independent neighbor groups keep reading.
cp "$tmp/order.ssw" "$tmp/bad-order.ssw"
printf '\003' | dd of="$tmp/bad-order.ssw" bs=1 seek=111 count=1 conv=notrunc status=none
if "$bin" audit "$tmp/bad-order.ssw" --format jsonl > "$tmp/bad-order.jsonl" 2> "$tmp/bad-order.err"; then
    echo "expected audit to reject the illegal channel order" >&2
    exit 1
fi
grep -F '"status":"rejected","group":40,"code":"layout","offset":111' "$tmp/bad-order.jsonl"
grep -F '"group":41,"status":"healthy"' "$tmp/bad-order.jsonl"
grep -F '"group":77,"status":"healthy"' "$tmp/bad-order.jsonl"
"$bin" locate "$tmp/bad-order.ssw" --group 41 --row 0 --channel 3 \
    | grep -F 'raw=-32768'
if "$bin" export "$tmp/bad-order.ssw" "$tmp/bad-order.csv" >/dev/null 2> "$tmp/bad-export.err"; then
    echo "expected partial export to exit non-zero" >&2
    exit 1
fi
grep -F 'rejected layout group=40 offset=111' "$tmp/bad-export.err"
grep -E '^41,0,3,260,-32768,-32768,14$' "$tmp/bad-order.csv"
grep -E '^77,0,3,328,14593470,14593470,7$' "$tmp/bad-order.csv"
