"""Counts the wave size each dumped DXIL container declares (PSV0: min, max)."""
import glob
import struct
import sys

counts = {}
for path in glob.glob(sys.argv[1]):
    data = open(path, "rb").read()
    at = data.find(b"PSV0")
    if at < 0:
        counts.setdefault("no PSV0", []).append(path)
        continue
    # The part's data begins after the FourCC and the size; it holds the
    # runtime info's size, then the info block, whose words 16 and 20 are the
    # narrowest and the widest wave (0 and 4294967295 for none).
    size = struct.unpack_from("<I", data, at + 4)[0]
    info = data[at + 8:at + 8 + size]
    lo, hi = struct.unpack_from("<II", info, 20)
    counts.setdefault((lo, hi), []).append(path)
for key, paths in sorted(counts.items(), key=lambda kv: -len(kv[1])):
    print(f"{len(paths):5d}  {key}  e.g. {paths[0].split(chr(92))[-1]}")
