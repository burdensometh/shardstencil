#!/bin/sh
# End-to-end demonstration of explicit group-boundary-list recovery.
#
# Story: the archive's main directory is damaged. The repairer has a
# shardboundaries 1 list saved from the same archive. The list is used only
# when explicitly passed; every listed group is re-verified from its physical
# bytes; positions and adoption basis are delivered; a list from a
# same-layout/different-values archive is rejected.
#
# Usage: sh scripts/boundary_demo.sh [path-to-shardstencil]
set -eu

case "${1:-target/debug/shardstencil}" in
    /*) bin="${1}" ;;
    *) bin="$PWD/${1:-target/debug/shardstencil}" ;;
esac

tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT

cat > "$tmp/a.txt" <<'EOF'
shardtext 2
group 5 - le
channel 1 i16 1 0 0 9
channel 2 u8 1 0 0 3
data
row 10 20
row -1 255
end
group 6 5 be
channel 7 u24 1 0 0 1
data
row 11184810
row 654321
end
EOF

cat > "$tmp/b.txt" <<'EOF'
shardtext 2
group 5 - le
channel 1 i16 1 0 0 9
channel 2 u8 1 0 0 3
data
row 77 88
row -2 1
end
group 6 5 be
channel 7 u24 1 0 0 1
data
row 12345678
row 123456
end
EOF

echo "== 1. build archive A and save its boundary list =="
"$bin" pack "$tmp/a.txt" "$tmp/a.ssw" --version 2 2>/dev/null
"$bin" boundaries "$tmp/a.ssw" "$tmp/list.txt" 2>/dev/null
cat "$tmp/list.txt"

echo "== 2. build archive B: identical layout, different measurements =="
"$bin" pack "$tmp/b.txt" "$tmp/b.ssw" --version 2 2>/dev/null

echo "== 3. damage A's main directory (tail directory region) =="
python3 - "$tmp/a.ssw" "$tmp/damaged.ssw" <<'PY'
import struct, sys
src, dst = sys.argv[1], sys.argv[2]
b = bytearray(open(src, 'rb').read())
start = struct.unpack_from('<Q', b, 8)[0]
for offset in range(start, len(b), 5):
    b[offset] ^= 0xFF
open(dst, 'wb').write(b)
PY

echo "== 4. without the list the old directory rules still reject the file =="
if "$bin" audit "$tmp/damaged.ssw" >/dev/null 2>"$tmp/old.err"; then
    echo "ERROR: old audit unexpectedly succeeded"; exit 1
fi
grep -F 'directory' "$tmp/old.err" | head -1

echo "== 5. explicitly verify the list; deliver report, positions and recovery =="
"$bin" verify-boundaries "$tmp/damaged.ssw" \
    --boundaries "$tmp/list.txt" \
    --format jsonl \
    --export "$tmp/words.jsonl" \
    --recover "$tmp/recovered.ssw" > "$tmp/report.jsonl" 2>"$tmp/verify.err"
grep -F '"kind":"boundary-summary"' "$tmp/report.jsonl"
grep -F '"archive_binding":"match"' "$tmp/report.jsonl" | wc -l
grep -F '"basis":{' "$tmp/words.jsonl" | wc -l
"$bin" audit "$tmp/recovered.ssw" | grep -F 'checked healthy=2 rejected=0 rows=4'

echo "== 6. locate a word at its original physical position via the list =="
"$bin" locate "$tmp/damaged.ssw" --boundaries "$tmp/list.txt" \
    --group 6 --row 1 --channel 7 --detail

echo "== 7. the same list must not serve archive B (different values) =="
if "$bin" verify-boundaries "$tmp/b.ssw" --boundaries "$tmp/list.txt" \
        --format jsonl > "$tmp/cross.jsonl" 2>/dev/null; then
    echo "ERROR: cross-archive list was accepted"; exit 1
fi
grep -F '"kind":"boundary-summary"' "$tmp/cross.jsonl" | grep -F '"adopted":0'

echo "== 8. a list with overlapping spans keeps only independent groups =="
python3 - "$tmp/list.txt" "$tmp/conflict.txt" <<'PY'
import sys
src, dst = sys.argv[1], sys.argv[2]
lines = open(src).read().splitlines()
parts = lines[3].split()
parts[3] = lines[2].split()[3]  # group 6 claims group 5's start
lines[3] = ' '.join(parts)
open(dst, 'w').write('\n'.join(lines) + '\n')
PY
if "$bin" verify-boundaries "$tmp/damaged.ssw" --boundaries "$tmp/conflict.txt" \
        --format jsonl > "$tmp/conflict.jsonl" 2>/dev/null; then
    echo "ERROR: conflicting list exited cleanly"; exit 1
fi
grep -F 'span-conflict-overlap' "$tmp/conflict.jsonl" | wc -l
grep -F '"kind":"boundary-summary"' "$tmp/conflict.jsonl"

echo "BOUNDARY DEMO OK"
