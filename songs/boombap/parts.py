import json
import random
import struct
import sys
from pathlib import Path

TEMPO = 90
BEAT_SECONDS = 60 / TEMPO
SWING = 0.04
STEP = 0.25

INTRO = range(0, 4)
VERSE_ONE = range(4, 20)
HOOK_ONE = range(20, 28)
VERSE_TWO = range(28, 44)
HOOK_TWO = range(44, 52)
OUTRO = range(52, 56)
FINAL_BAR = 56
SONG_BARS = 59

CHORDS = ["Dm9", "Gm9", "Bbmaj7", "A7b13"]

GUITAR_VOICINGS = {
    "Dm9": [50, 53, 60, 64, 69],
    "Gm9": [43, 53, 58, 62, 69],
    "Bbmaj7": [46, 53, 57, 62, 65],
    "A7b13": [45, 55, 61, 65, 69],
}

RHODES_VOICINGS = {
    "Dm9": [53, 57, 60, 64],
    "Gm9": [53, 57, 58, 62],
    "Bbmaj7": [57, 60, 62, 65],
    "A7b13": [55, 58, 61, 65],
}

BASS_BARS = {
    "Dm9": [(38, 0.0, 1.6, 0.95), (38, 2.5, 0.4, 0.75), (45, 3.0, 0.45, 0.7), (41, 3.5, 0.4, 0.72)],
    "Gm9": [(31, 0.0, 1.6, 0.95), (31, 2.5, 0.4, 0.75), (38, 3.0, 0.45, 0.7), (33, 3.5, 0.4, 0.72)],
    "Bbmaj7": [(34, 0.0, 1.6, 0.95), (34, 2.5, 0.4, 0.75), (41, 3.0, 0.45, 0.7), (32, 3.5, 0.4, 0.72)],
    "A7b13": [(33, 0.0, 1.6, 0.95), (33, 2.5, 0.4, 0.75), (40, 3.0, 0.45, 0.7), (37, 3.5, 0.4, 0.72)],
}

PICKING = [
    [(0, 0), (3, 0), (3, 2), (4, 4), (6, 1), (8, 3), (10, 2), (11, 4), (14, 1)],
    [(0, 0), (0, 3), (3, 2), (4, 4), (6, 1), (8, 3), (9, 2), (12, 4), (14, 3)],
]

MELODY = [
    [(81, 0.0, 0.9), (84, 1.0, 0.45), (86, 1.5, 0.9), (84, 2.5, 0.45), (81, 3.0, 1.0)],
    [(82, 0.0, 1.4), (81, 1.5, 0.45), (79, 2.0, 0.9), (77, 3.0, 0.9)],
    [(77, 0.0, 0.9), (81, 1.0, 0.45), (79, 1.5, 0.45), (77, 2.0, 0.9), (74, 3.0, 0.9)],
    [(76, 0.0, 1.4), (77, 1.5, 0.45), (73, 2.0, 1.9)],
    [(81, 0.0, 0.9), (84, 1.0, 0.45), (86, 1.5, 0.9), (84, 2.5, 0.45), (81, 3.0, 1.0)],
    [(82, 0.0, 0.9), (84, 1.0, 0.45), (86, 1.5, 0.9), (84, 2.5, 0.45), (82, 3.0, 0.9)],
    [(81, 0.0, 0.9), (77, 1.0, 0.45), (79, 1.5, 0.45), (81, 2.0, 0.45), (84, 2.5, 1.4)],
    [(85, 0.0, 1.4), (81, 2.0, 1.9)],
]

ANSWERS = {
    2: [(74, 2.0, 0.45), (77, 2.5, 0.45), (81, 3.0, 0.9)],
    3: [(79, 0.0, 0.9), (76, 1.0, 1.4)],
}

KICK, SNARE, CLOSED, OPEN, TAMBOURINE, SHAKER = 36, 38, 42, 46, 54, 82

rng = random.Random(1994)


def ms(value):
    return value / 1000 / BEAT_SECONDS


def human(spread_ms):
    return rng.uniform(-spread_ms, spread_ms) / 1000 / BEAT_SECONDS


def vary(velocity, amount=0.05):
    return min(max(velocity + rng.uniform(-amount, amount), 0.05), 1.0)


def swung(step):
    return step * STEP + (SWING if step % 2 == 1 else 0.0)


def chord(bar):
    return CHORDS[bar % 4]


def note(pitch, start, length, velocity):
    return (pitch, round(max(start, 0.0), 5), round(max(length, 0.02), 5), round(velocity, 4))


def guitar():
    notes = []
    for bar in [*INTRO, *VERSE_ONE, *HOOK_ONE, *VERSE_TWO, *HOOK_TWO, *OUTRO]:
        voicing = GUITAR_VOICINGS[chord(bar)]
        pattern = PICKING[bar % 2]
        plucks = []
        for step, string in pattern:
            start = bar * 4 + swung(step) + human(7)
            velocity = {0: 0.78, 4: 0.68}.get(string, 0.58)
            plucks.append((string, start, vary(velocity)))
        bar_end = (bar + 1) * 4 + 0.02
        for index, (string, start, velocity) in enumerate(plucks):
            later = [s for (other, s, _) in plucks[index + 1:] if other == string]
            end = later[0] if later else bar_end
            notes.append(note(voicing[string], start, end - start, velocity))
    strum = GUITAR_VOICINGS["Dm9"]
    for index, pitch in enumerate(strum):
        start = FINAL_BAR * 4 + index * ms(14)
        notes.append(note(pitch, start, 7.5 - index * ms(14), vary(0.7 - index * 0.03)))
    return notes


def bass():
    notes = []
    for bar in [*VERSE_ONE, *HOOK_ONE, *VERSE_TWO, *HOOK_TWO]:
        pattern = BASS_BARS[chord(bar)]
        drop = bar in (VERSE_ONE[-1], VERSE_TWO[-1])
        for pitch, beat, length, velocity in pattern:
            if drop and beat >= 3.0:
                continue
            notes.append(note(pitch, bar * 4 + beat + human(5), length, vary(velocity, 0.04)))
        if bar in VERSE_TWO or bar in HOOK_TWO:
            if bar % 2 == 1 and not drop:
                root = pattern[0][0]
                notes.append(note(root + 12, bar * 4 + swung(7) + human(5), 0.2, vary(0.55)))
    notes.append(note(38, FINAL_BAR * 4, 6.0, 0.95))
    return notes


def kick():
    notes = []
    for bar in [*VERSE_ONE, *HOOK_ONE, *VERSE_TWO, *HOOK_TWO]:
        phrase_end = bar % 8 == 7
        pattern = {0: 1.0, 7: 0.7, 10: 0.95} if bar % 2 == 0 else {0: 1.0, 3: 0.6, 10: 0.95, 15: 0.65}
        if phrase_end:
            pattern = {0: 1.0, 10: 0.9, 13: 0.75}
        if bar in (VERSE_ONE[-1], VERSE_TWO[-1]):
            pattern = {0: 1.0, 10: 0.95}
        for step, velocity in pattern.items():
            notes.append(note(KICK, bar * 4 + swung(step) + human(3), 0.1, vary(velocity, 0.03)))
    notes.append(note(KICK, FINAL_BAR * 4, 0.1, 1.0))
    return notes


def snare():
    notes = []
    lay_back = ms(12)
    for bar in [*VERSE_ONE, *HOOK_ONE, *VERSE_TWO, *HOOK_TWO]:
        hits = {4: 1.0, 12: 1.0}
        ghosts = {9: 0.22, 15: 0.28} if bar % 2 == 0 else {6: 0.2, 14: 0.26}
        if bar % 8 == 7:
            ghosts = {13: 0.3, 14: 0.42, 15: 0.58}
        if bar in (VERSE_ONE[-1], VERSE_TWO[-1]):
            ghosts = {}
        for step, velocity in {**ghosts, **hits}.items():
            offset = lay_back if step in (4, 12) else 0.0
            notes.append(note(SNARE, bar * 4 + swung(step) + offset + human(4), 0.1, vary(velocity, 0.04)))
    return notes


def hats():
    notes = []
    accents = [0.78, 0.48, 0.72, 0.5, 0.78, 0.48, 0.72, 0.55]
    for bar in [*VERSE_ONE, *HOOK_ONE, *VERSE_TWO, *HOOK_TWO]:
        hook = bar in HOOK_ONE or bar in HOOK_TWO
        drop = bar in (VERSE_ONE[-1], VERSE_TWO[-1])
        steps = {step: accents[step // 2] for step in range(0, 16, 2)}
        if hook or bar in VERSE_TWO:
            steps.update({7: 0.32, 15: 0.3})
        opened = hook and bar % 4 == 3
        if opened:
            steps.pop(15, None)
        if drop:
            steps = {step: v for step, v in steps.items() if step < 12}
        for step, velocity in sorted(steps.items()):
            start = bar * 4 + swung(step) + human(4)
            if opened and step == 14:
                notes.append(note(OPEN, start, (bar + 1) * 4 - start, vary(0.62, 0.03)))
            else:
                notes.append(note(CLOSED, start, 0.1, vary(velocity, 0.04)))
        if hook:
            for step in (4, 12):
                notes.append(note(TAMBOURINE, bar * 4 + swung(step) + ms(12) + human(4), 0.1, vary(0.5, 0.04)))
        if hook or bar in VERSE_TWO[8:]:
            level = 0.42 if hook else 0.3
            for step in range(16):
                velocity = level * (1.0 if step % 4 == 0 else 0.55 if step % 2 == 0 else 0.4)
                notes.append(note(SHAKER, bar * 4 + swung(step) + human(3), 0.1, vary(velocity, 0.03)))
    return notes


def rhodes():
    notes = []
    for bar in range(SONG_BARS):
        if bar >= FINAL_BAR:
            continue
        voicing = RHODES_VOICINGS[chord(bar)]
        hook = bar in HOOK_ONE or bar in HOOK_TWO
        if bar in INTRO[2:] or bar in VERSE_ONE[8:] or bar in OUTRO:
            hits = [(0.0, 3.6, 0.42)]
        elif bar in VERSE_TWO:
            hits = [(0.0, 1.4, 0.48), (2.5, 1.3, 0.4)]
        elif hook:
            hits = [(0.0, 1.2, 0.55), (1.75, 0.5, 0.42), (2.5, 1.3, 0.5)]
        else:
            continue
        for beat, length, velocity in hits:
            for index, pitch in enumerate(voicing):
                start = bar * 4 + beat + index * ms(6) + human(4)
                notes.append(note(pitch, start, length, vary(velocity, 0.04)))
    for index, pitch in enumerate(RHODES_VOICINGS["Dm9"]):
        notes.append(note(pitch, FINAL_BAR * 4 + index * ms(8), 7.0, vary(0.45, 0.03)))
    return notes


def vibes():
    notes = []
    lay_back = ms(15)
    for section in (HOOK_ONE, HOOK_TWO):
        for offset, bar in enumerate(section):
            for pitch, beat, length in MELODY[offset]:
                velocity = 0.72 if beat in (0.0, 2.0) else 0.6
                notes.append(note(pitch, bar * 4 + beat + lay_back + human(5), length, vary(velocity)))
    for bar in VERSE_TWO[8:]:
        phrase = ANSWERS.get(bar % 4)
        if phrase:
            for pitch, beat, length in phrase:
                notes.append(note(pitch, bar * 4 + beat + lay_back + human(5), length, vary(0.5)))
    for offset, bar in enumerate(OUTRO[:2]):
        for pitch, beat, length in MELODY[offset]:
            notes.append(note(pitch, bar * 4 + beat + lay_back + human(5), length, vary(0.5)))
    notes.append(note(81, FINAL_BAR * 4 + lay_back, 7.0, 0.55))
    return notes


PARTS = {
    "guitar": guitar,
    "bass": bass,
    "kick": kick,
    "snare": snare,
    "hats": hats,
    "rhodes": rhodes,
    "vibes": vibes,
}


def variable_length(value):
    out = [value & 0x7F]
    value >>= 7
    while value:
        out.insert(0, (value & 0x7F) | 0x80)
        value >>= 7
    return bytes(out)


def midi_velocity(velocity):
    return max(1, min(127, round(velocity * 127)))


DIVISION = 960


EXACT_FILE_TEMPO_US = 500_000
FILE_DIVISION = round(EXACT_FILE_TEMPO_US / 1e6 * DIVISION / BEAT_SECONDS)
assert abs(EXACT_FILE_TEMPO_US / 1e6 / FILE_DIVISION - BEAT_SECONDS / DIVISION) < 1e-15


def ticks(start, length):
    return round(start * DIVISION), round((start + length) * DIVISION)


def midi_file(notes, path):
    events = []
    for pitch, start, length, velocity in notes:
        first, last = ticks(start, length)
        events.append((last, 0, bytes([0x80, pitch, 0])))
        events.append((first, 1, bytes([0x90, pitch, midi_velocity(velocity)])))
    events.sort(key=lambda e: (e[0], e[1]))
    track = bytearray(b"\x00\xff\x51\x03" + EXACT_FILE_TEMPO_US.to_bytes(3, "big"))
    last = 0
    for tick, _, message in events:
        track += variable_length(tick - last) + message
        last = tick
    track += b"\x00\xff\x2f\x00"
    header = b"MThd" + struct.pack(">IHHH", 6, 0, 1, FILE_DIVISION)
    Path(path).write_bytes(header + b"MTrk" + struct.pack(">I", len(track)) + track)


def lua_table(parts, path):
    lines = ["return {", f"  tempo = {TEMPO},", f"  bars = {SONG_BARS},", f"  division = {DIVISION},"]
    for name, notes in parts.items():
        lines.append(f"  {name} = {{")
        for pitch, start, length, velocity in notes:
            first, last = ticks(start, length)
            lines.append(f"    {{{pitch}, {first}, {last}, {midi_velocity(velocity)}}},")
        lines.append("  },")
    lines.append("}")
    Path(path).write_text("\n".join(lines) + "\n")


if __name__ == "__main__":
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    parts = {name: part() for name, part in PARTS.items()}
    for name, notes in parts.items():
        if min(start for _, start, _, _ in notes) < 0:
            raise SystemExit(f"{name} has a note before the song starts")
        midi_file(notes, out / f"{name}.mid")
    lua_table(parts, out / "parts.lua")
    summary = {name: len(notes) for name, notes in parts.items()}
    summary["seconds"] = round(SONG_BARS * 4 * BEAT_SECONDS, 2)
    print(json.dumps(summary))
