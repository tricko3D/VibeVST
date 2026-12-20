import base64
import json
import math
import re
import struct
import sys


def read_wav(path):
    data = open(path, "rb").read()
    pos, fmt, frames = 12, None, None
    while pos < len(data):
        tag, size = data[pos:pos + 4], struct.unpack("<I", data[pos + 4:pos + 8])[0]
        body = data[pos + 8:pos + 8 + size]
        if tag == b"fmt ":
            code, channels, rate = struct.unpack("<HHI", body[:8])
            bits = struct.unpack("<H", body[14:16])[0]
            if code == 0xFFFE:
                code = struct.unpack("<H", body[24:26])[0]
            fmt = (code, channels, rate, bits)
        elif tag == b"data":
            code, channels, rate, bits = fmt
            if code != 3:
                sys.exit(f"{path} is not floating point: {fmt}")
            kind = "d" if bits == 64 else "f"
            values = struct.unpack(f"<{size // (bits // 8)}{kind}", body)
            frames = [values[i:i + channels] for i in range(0, len(values), channels)]
        pos += 8 + size + (size & 1)
    return fmt, frames


def saved_state(project):
    text = open(project).read()
    block = re.split(r'<VST "VST3i?: VibeVST (?:Instrument|Effect)', text)[1].split("\n", 1)[1].split(">")[0]
    raw = b"".join(base64.b64decode(line.strip()) for line in block.splitlines() if line.strip())
    start = raw.index(b'{"format"')
    depth = 0
    for end in range(start, len(raw)):
        depth += {ord("{"): 1, ord("}"): -1}.get(raw[end], 0)
        if depth == 0:
            return json.loads(raw[start:end + 1])
    sys.exit("no VibeVST state in the project")


def spelled(default, value):
    if default.startswith("["):
        return re.findall(r'"([^"]*)"', default)[int(value)]
    for suffix, convert in [
        ("dB", lambda v: 20 * math.log10(v)),
        ("st", lambda v: 12 * math.log2(v)),
        ("ct", lambda v: 1200 * math.log2(v)),
        ("ms", lambda v: v * 1000),
        ("kHz", lambda v: v),
        ("Hz", lambda v: v),
        ("s", lambda v: v * 1000),
    ]:
        if default.endswith(suffix):
            unit = {"kHz": "Hz", "s": "ms"}.get(suffix, suffix)
            return f"{convert(value)!r}{unit}"
    return repr(value)


def params(project):
    state = saved_state(project)
    declared = {}
    for name, default, choices in re.findall(r'^\s*param (\w+) = ("[^"]*"|\S+)(?: in (\[[^\]]*\]))?', state["source"], re.M):
        declared[name] = choices or default
    return [
        f"--param={name}={spelled(declared[name], value)}"
        for name, value in state["values"].items()
        if name in declared
    ]


def compare(host_path, reference_path, tolerance):
    _, host = read_wav(host_path)
    _, reference = read_wav(reference_path)
    if len(host) != len(reference):
        print(f"lengths differ: {len(host)} and {len(reference)} frames")
        return 1
    difference = max(abs(h - r) for a, b in zip(host, reference) for h, r in zip(a, b))
    peak = max(abs(v) for frame in reference for v in frame)
    db = lambda x: 20 * math.log10(max(x, 1e-300))
    print(f"{len(host)} frames, peak {db(peak):.1f} dBFS, largest difference {difference:.2e} ({db(difference):.1f} dBFS)")
    return 0 if difference <= tolerance else 1


if __name__ == "__main__":
    command = sys.argv[1]
    if command == "params":
        print("\n".join(params(sys.argv[2])))
    elif command == "compare":
        sys.exit(compare(sys.argv[2], sys.argv[3], float(sys.argv[4]) if len(sys.argv) > 4 else 1e-6))
    elif command == "noise":
        import random
        random.seed(7)
        rate, frames = 48000, 48000 * 3
        data = b"".join(struct.pack("<ff", random.uniform(-0.5, 0.5), random.uniform(-0.5, 0.5)) for _ in range(frames))
        fmt = struct.pack("<HHIIHH", 3, 2, rate, rate * 8, 8, 32)
        with open(sys.argv[2], "wb") as out:
            out.write(b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt) + 8 + len(data)) + b"WAVE")
            out.write(b"fmt " + struct.pack("<I", len(fmt)) + fmt + b"data" + struct.pack("<I", len(data)) + data)
    else:
        sys.exit(f"unknown command {command}")
