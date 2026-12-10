"""Demonstrate the legacy weakness: scramble SSW1 shared decimal places.

SSW1 stores the group-wide places in group-header byte 19, which no CRC
covers. We change it (keeping 0..=18 legal) and refresh every CRC that does
exist, so all structural checks still pass while every measurement's
magnitude silently changes.
"""
import argparse
import struct
import zlib

ENTRY_SIZE = 40
GROUP_HEADER_SIZE = 32


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("input")
    ap.add_argument("output")
    ap.add_argument("--group", type=int, required=True)
    ap.add_argument("--new-places", type=int, required=True)
    args = ap.parse_args()

    with open(args.input, "rb") as fh:
        data = bytearray(fh.read())

    magic = bytes(data[:4])
    assert magic == b"SSW1", f"expected SSW1, got {magic!r}"
    count = struct.unpack_from("<I", data, 4)[0]
    dir_start = struct.unpack_from("<Q", data, 8)[0]

    for i in range(count):
        base = dir_start + i * ENTRY_SIZE
        gid = struct.unpack_from("<I", data, base)[0]
        if gid == args.group:
            gstart = struct.unpack_from("<Q", data, base + 8)[0]
            entry = base
            break
    else:
        raise SystemExit(f"group {args.group} not found")

    old = data[gstart + 19]
    assert 0 <= args.new_places <= 18
    data[gstart + 19] = args.new_places  # shared_places, uncovered by any CRC

    # Refresh directory + header CRCs; body CRC region does not include byte 19.
    dir_crc = zlib.crc32(bytes(data[dir_start:dir_start + count * ENTRY_SIZE])) & 0xFFFFFFFF
    struct.pack_into("<I", data, 24, dir_crc)
    struct.pack_into("<I", data, 32, zlib.crc32(bytes(data[:32])) & 0xFFFFFFFF)
    _ = entry

    with open(args.output, "wb") as fh:
        fh.write(data)
    print(f"SSW1 group {args.group}: shared places {old} -> {args.new_places}; all CRCs still valid")


if __name__ == "__main__":
    main()
