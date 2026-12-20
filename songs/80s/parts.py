import struct
import sys
from pathlib import Path

BARS = 8
PROGRESSION = ["Am", "F", "C", "G"] * 2
BASS_ROOTS = {"Am": 45, "F": 41, "C": 36, "G": 43}

LEAD_BARS = [
    [(69, 0, 0.5), (72, 0.5, 0.5), (76, 1, 1), (74, 2, 0.5), (72, 2.5, 0.5), (74, 3, 1)],
    [(72, 0, 0.5), (69, 0.5, 1.5), (67, 2.5, 0.5), (69, 3, 0.5), (72, 3.5, 0.5)],
    [(76, 0, 1.5), (79, 1.5, 0.5), (76, 2, 0.5), (74, 2.5, 0.5), (72, 3, 1)],
    [(74, 0, 1.5), (71, 1.5, 0.5), (67, 2, 1.5)],
    [(69, 0, 0.5), (72, 0.5, 0.5), (76, 1, 1), (74, 2, 0.5), (72, 2.5, 0.5), (74, 3, 1)],
    [(81, 0, 1), (79, 1, 0.5), (77, 1.5, 0.5), (76, 2, 1), (72, 3, 1)],
    [(79, 0, 0.75), (76, 0.75, 0.75), (72, 1.5, 0.5), (76, 2, 0.5), (79, 2.5, 0.5), (84, 3, 1)],
    [(83, 0, 1.5), (81, 1.5, 0.5), (79, 2, 1), (74, 3, 0.5), (76, 3.5, 0.5)],
]


def lead():
    notes = []
    for bar, phrase in enumerate(LEAD_BARS):
        for index, (pitch, start, length) in enumerate(phrase):
            accent = 112 if start in (0, 2) else 96
            notes.append((pitch, bar * 4 + start, length - 0.06, accent - (index % 2) * 6))
    return notes


def bass():
    notes = []
    for bar, chord in enumerate(PROGRESSION):
        root = BASS_ROOTS[chord]
        pattern = [root, root, root + 12, root, root, root, root + 12, root]
        if bar == BARS - 1:
            pattern = [root, root, root + 12, root, 47, 48, 50, 52]
        for step, pitch in enumerate(pattern):
            velocity = 118 if step % 2 == 0 else 88
            notes.append((pitch, bar * 4 + step * 0.5, 0.36, velocity))
    return notes


KICK, SNARE, HAT, OPEN_HAT = 36, 38, 42, 46
SWING = 0.035


def drums():
    notes = []
    for bar in range(BARS):
        base = bar * 4
        for beat in (0, 1.5, 2):
            notes.append((KICK, base + beat, 0.2, 120 if beat != 1.5 else 100))
        if bar % 4 == 3:
            notes.append((KICK, base + 3.75, 0.2, 96))
        if bar == BARS - 1:
            notes.append((SNARE, base + 1, 0.2, 118))
            for step, velocity in enumerate([72, 88, 104, 124]):
                notes.append((SNARE, base + 3 + step * 0.25, 0.2, velocity))
        else:
            for beat in (1, 3):
                notes.append((SNARE, base + beat, 0.2, 118))
        for sixteenth in range(16):
            start = sixteenth * 0.25
            if start == 3.5:
                notes.append((OPEN_HAT, base + start + SWING, 0.2, 92))
                continue
            if start == 3.75:
                continue
            swing = SWING if sixteenth % 2 == 1 else 0.0
            velocity = [104, 52, 76, 58][sixteenth % 4] + (bar * 7 + sixteenth * 5) % 9
            notes.append((HAT, base + start + swing, 0.1, velocity))
    return notes


PARTS = {"lead": lead, "bass": bass, "drums": drums}


def variable_length(value):
    out = [value & 0x7F]
    value >>= 7
    while value:
        out.insert(0, (value & 0x7F) | 0x80)
        value >>= 7
    return bytes(out)


def midi_file(notes, path):
    division = 960
    events = []
    for pitch, start, length, velocity in notes:
        events.append((round((start + length) * division), 0, bytes([0x80, pitch, 0])))
        events.append((round(start * division), 1, bytes([0x90, pitch, velocity])))
    events.sort(key=lambda e: (e[0], e[1]))
    track = bytearray(b"\x00\xff\x51\x03" + (500000).to_bytes(3, "big"))
    last = 0
    for tick, _, message in events:
        track += variable_length(tick - last) + message
        last = tick
    track += b"\x00\xff\x2f\x00"
    header = b"MThd" + struct.pack(">IHHH", 6, 0, 1, division)
    Path(path).write_bytes(header + b"MTrk" + struct.pack(">I", len(track)) + track)


def lua_table(path):
    lines = ["return {"]
    for name, part in PARTS.items():
        lines.append(f"  {name} = {{")
        for pitch, start, length, velocity in part():
            lines.append(f"    {{{pitch}, {start!r}, {length!r}, {velocity}}},")
        lines.append("  },")
    lines.append("}")
    Path(path).write_text("\n".join(lines) + "\n")


if __name__ == "__main__":
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for name, part in PARTS.items():
        midi_file(part(), out / f"{name}.mid")
    lua_table(out / "parts.lua")
