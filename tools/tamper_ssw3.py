"""Simulate the legacy decimal-place scramble against an SSW3 archive.

Mutates one channel's places byte (kept inside the legal 0..=18 range), then
recomputes that group's body CRC and rewrites both the group-header CRC and
the directory-entry CRC so every structural/body check passes. The only thing
left stale is the independent calibration seal in the directory entry.
"""
import argparse
import struct
import zlib

ENTRY_SIZE = 40
GROUP_HEADER_SIZE = 32
CHANNEL_SIZE = 32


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
    assert magic == b"SSW3", f"expected SSW3, got {magic!r}"
    count = struct.unpack_from("<I", data, 4)[0]
    dir_start = struct.unpack_from("<Q", data, 8)[0]

    target = None
    for i in range(count):
        base = dir_start + i * ENTRY_SIZE
        gid = struct.unpack_from("<I", data, base)[0]
        if gid == args.group:
            target = base
            gstart = struct.unpack_from("<Q", data, base + 8)[0]
            glen = struct.unpack_from("<Q", data, base + 16)[0]
            nch = struct.unpack_from("<H", data, base + 28)[0]
            break
    assert target is not None, f"group {args.group} not found"

    # Channel table starts right after the group header; mutate the first
    # channel's places byte (offset 6 within each 32-byte descriptor).
    first_channel = gstart + GROUP_HEADER_SIZE
    old_places = data[first_channel + 6]
    assert 0 <= args.new_places <= 18
    data[first_channel + 6] = args.new_places

    # Recompute body CRC over channel descriptors + all encoded rows.
    body_start = gstart + GROUP_HEADER_SIZE
    body_end = gstart + glen
    new_crc = zlib.crc32(bytes(data[body_start:body_end])) & 0xFFFFFFFF
    struct.pack_into("<I", data, gstart + 24, new_crc)   # group header body CRC
    struct.pack_into("<I", data, target + 32, new_crc)   # directory entry CRC

    # Directory CRC and file header CRC must be refreshed for structural validity.
    dir_len = count * ENTRY_SIZE
    dir_crc = zlib.crc32(bytes(data[dir_start:dir_start + dir_len])) & 0xFFFFFFFF
    struct.pack_into("<I", data, 24, dir_crc)
    header_crc = zlib.crc32(bytes(data[:32])) & 0xFFFFFFFF
    struct.pack_into("<I", data, 32, header_crc)

    with open(args.output, "wb") as fh:
        fh.write(data)
    print(f"group {args.group}: places {old_places} -> {args.new_places}; "
          f"body CRC refreshed to {new_crc:08x}; seal at entry offset {target + 36} left stale")


if __name__ == "__main__":
    main()
