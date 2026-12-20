import json
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
VIBE = ROOT / "target" / "release" / "vibe"
sys.path.insert(0, str(HERE))
import parts  # noqa: E402

SECTIONS = {
    "intro": parts.INTRO,
    "verse 1": parts.VERSE_ONE,
    "hook 1": parts.HOOK_ONE,
    "verse 2": parts.VERSE_TWO,
    "hook 2": parts.HOOK_TWO,
    "outro": parts.OUTRO,
}


def gain(db):
    return 10 ** (db / 20)


def read_wav(path):
    data = Path(path).read_bytes()
    position = 12
    channels = rate = bits = None
    samples = None
    while position < len(data):
        kind = data[position:position + 4]
        size = int.from_bytes(data[position + 4:position + 8], "little")
        body = data[position + 8:position + 8 + size]
        if kind == b"fmt ":
            channels = int.from_bytes(body[2:4], "little")
            rate = int.from_bytes(body[4:8], "little")
            bits = int.from_bytes(body[14:16], "little")
        elif kind == b"data":
            dtype = {32: "<f4", 64: "<f8"}[bits]
            samples = np.frombuffer(body, dtype=dtype).astype(np.float64)
        position += 8 + size + (size & 1)
    return samples.reshape(-1, channels), rate


def write_wav(path, signal, rate):
    frames = np.asarray(signal, dtype="<f4")
    body = frames.tobytes()
    header = b"RIFF" + (36 + len(body)).to_bytes(4, "little") + b"WAVE"
    fmt = (b"fmt " + (16).to_bytes(4, "little") + (3).to_bytes(2, "little")
           + (2).to_bytes(2, "little") + rate.to_bytes(4, "little")
           + (rate * 8).to_bytes(4, "little") + (8).to_bytes(2, "little") + (32).to_bytes(2, "little"))
    Path(path).write_bytes(header + fmt + b"data" + len(body).to_bytes(4, "little") + body)


def bake(program, params):
    text = (HERE / program).read_text()
    for name, value in params.items():
        pattern = re.compile(rf"(    param {re.escape(name)} = )(\S+)( in )")
        text, count = pattern.subn(lambda m: m.group(1) + value + m.group(3), text)
        if count != 1:
            raise SystemExit(f"{program} has no single parameter `{name}`")
    return text


def render(program_path, output, rate, seconds, midi=None, source=None):
    command = [str(VIBE), "render", str(program_path), "-o", str(output),
               "--rate", str(rate), "--seconds", f"{seconds:.6f}"]
    if midi:
        command += ["--midi", str(midi)]
    if source:
        command += ["--input", str(source)]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode != 0:
        raise SystemExit(result.stderr or result.stdout)
    signal, _ = read_wav(output)
    return signal


def k_weighted(signal, rate):
    count = len(signal)
    size = 1 << int(np.ceil(np.log2(count + rate)))
    freqs = np.fft.rfftfreq(size, 1 / rate)
    z = np.exp(1j * 2 * np.pi * freqs / rate)

    def biquad(b, a):
        return (b[0] + b[1] / z + b[2] / z ** 2) / (a[0] + a[1] / z + a[2] / z ** 2)

    f0, g, q = 1681.974450955533, 3.999843853973347, 0.7071752369554196
    k = np.tan(np.pi * f0 / rate)
    vh, vb = 10 ** (g / 20), 10 ** (g / 20) ** 0.4996667741545416
    a0 = 1 + k / q + k * k
    shelf = biquad([(vh + vb * k / q + k * k) / a0, 2 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0],
                   [1, 2 * (k * k - 1) / a0, (1 - k / q + k * k) / a0])
    f0, q = 38.13547087602444, 0.5003270373238773
    k = np.tan(np.pi * f0 / rate)
    a0 = 1 + k / q + k * k
    high = biquad([1, -2, 1], [1, 2 * (k * k - 1) / a0, (1 - k / q + k * k) / a0])
    response = shelf * high
    spectrum = np.fft.rfft(signal, n=size, axis=0) * response[:, None]
    return np.fft.irfft(spectrum, n=size, axis=0)[:count]


def loudness(signal, rate):
    weighted = k_weighted(signal, rate)
    block, hop = int(0.4 * rate), int(0.1 * rate)
    powers = []
    for start in range(0, len(weighted) - block + 1, hop):
        powers.append(np.sum(np.mean(weighted[start:start + block] ** 2, axis=0)))
    powers = np.array(powers)
    if len(powers) == 0:
        return float("-inf")
    levels = -0.691 + 10 * np.log10(np.maximum(powers, 1e-20))
    gated = powers[levels > -70]
    if len(gated) == 0:
        return float("-inf")
    relative = -0.691 + 10 * np.log10(np.mean(gated)) - 10
    final = gated[(-0.691 + 10 * np.log10(gated)) > relative]
    return float(-0.691 + 10 * np.log10(np.mean(final)))


def true_peak(signal):
    spectrum = np.fft.rfft(signal, axis=0)
    upsampled = np.fft.irfft(spectrum, n=len(signal) * 4, axis=0) * 4
    return 20 * np.log10(max(np.max(np.abs(upsampled)), 1e-12))


def db(value):
    return 20 * np.log10(max(value, 1e-12))


def bands(signal, rate):
    mono = signal.mean(axis=1)
    spectrum = np.abs(np.fft.rfft(mono)) ** 2
    freqs = np.fft.rfftfreq(len(mono), 1 / rate)
    edges = [20, 60, 250, 2000, 6000, 20000]
    total = spectrum[(freqs >= 20) & (freqs < 20000)].sum()
    return {f"{lo}-{hi}": round(10 * np.log10(spectrum[(freqs >= lo) & (freqs < hi)].sum() / total + 1e-20), 1)
            for lo, hi in zip(edges, edges[1:])}


def section_slice(bars, rate):
    seconds = parts.BEAT_SECONDS * 4
    return slice(int(bars[0] * seconds * rate), int((bars[-1] + 1) * seconds * rate))


def report(name, signal, rate):
    peak = db(np.max(np.abs(signal)))
    rms = db(np.sqrt(np.mean(signal ** 2)))
    left, right = signal[:, 0], signal[:, 1]
    correlation = float(np.sum(left * right) / np.sqrt(np.sum(left ** 2) * np.sum(right ** 2) + 1e-30))
    return {"name": name, "peak_db": round(peak, 1), "rms_db": round(rms, 1),
            "lufs": round(loudness(signal, rate), 1), "correlation": round(correlation, 2),
            "bands": bands(signal, rate)}


TRACK_NAMES = {
    "kick": "Kick",
    "snare": "Snare",
    "hats": "Hats",
    "bass": "Upright Bass",
    "guitar": "Acoustic Guitar",
    "rhodes": "Rhodes",
    "vibes": "Vibraphone",
}


def write_setup(config, path):
    def entry(fields):
        return "    {" + ", ".join(f"{key} = {value}" for key, value in fields.items()) + "},"

    def text(value):
        return json.dumps(value)

    tracks = config["tracks"]
    drums = [name for name, track in tracks.items() if track.get("bus") == "drums"]
    others = [name for name, track in tracks.items() if "bus" not in track]
    lines = ["return {", f"  rate = {config['rate']},", "  tracks = {"]
    lines.append(entry({"name": text("Drums"), "program": text("drums.vibe"), "kind": text("effect"),
                        "volume": repr(gain(config["buses"]["drums"]["volume_db"])), "folder": "1"}))
    for index, name in enumerate(drums + others):
        fields = {"name": text(TRACK_NAMES[name]), "program": text(f"{name}.vibe"), "kind": text("instrument"),
                  "part": text(name), "volume": repr(gain(tracks[name]["volume_db"])),
                  "folder": "-1" if index == len(drums) - 1 else "0"}
        if "reverb_db" in tracks[name]:
            fields["reverb"] = repr(gain(tracks[name]["reverb_db"]))
        lines.append(entry(fields))
    lines.append(entry({"name": text("Room"), "program": text("reverb.vibe"), "kind": text("effect"),
                        "volume": repr(gain(config["buses"]["reverb"]["volume_db"])), "folder": "0"}))
    lines += ["  },", '  master = "master.vibe",', "}"]
    Path(path).write_text("\n".join(lines) + "\n")


def main(out):
    out = Path(out)
    config = json.loads((HERE / "mix.json").read_text())
    rate = config["rate"]
    seconds = parts.SONG_BARS * 4 * parts.BEAT_SECONDS
    midi = out / "parts"
    subprocess.run([sys.executable, str(HERE / "parts.py"), str(midi)], check=True, capture_output=True)
    programs = out / "programs"
    programs.mkdir(parents=True, exist_ok=True)
    stems = out / "stems"
    stems.mkdir(exist_ok=True)

    baked = {}
    for name, track in {**config["tracks"], **config["buses"], "master": config["master"]}.items():
        path = programs / f"{name}.vibe"
        path.write_text(bake(track["program"], track.get("params", {})))
        baked[name] = path

    with ThreadPoolExecutor() as pool:
        futures = {name: pool.submit(render, baked[name], stems / f"{name}.wav", rate, seconds, midi / f"{name}.mid")
                   for name in config["tracks"]}
        dry = {name: future.result() for name, future in futures.items()}

    faded = {name: dry[name] * gain(track["volume_db"]) for name, track in config["tracks"].items()}
    length = max(len(s) for s in faded.values())
    silence = np.zeros((length, 2))

    drum_in = sum((faded[n] for n, t in config["tracks"].items() if t.get("bus") == "drums"), silence.copy())
    write_wav(stems / "drums_in.wav", drum_in, rate)
    drums = render(baked["drums"], stems / "drums.wav", rate, seconds, source=stems / "drums_in.wav")
    drums = drums * gain(config["buses"]["drums"]["volume_db"])

    reverb_in = sum((faded[n] * gain(t["reverb_db"]) for n, t in config["tracks"].items() if "reverb_db" in t),
                    silence.copy())
    write_wav(stems / "reverb_in.wav", reverb_in, rate)
    reverb = render(baked["reverb"], stems / "reverb.wav", rate, seconds, source=stems / "reverb_in.wav")
    reverb = reverb * gain(config["buses"]["reverb"]["volume_db"])

    direct = sum((faded[n] for n, t in config["tracks"].items() if "bus" not in t), silence.copy())
    master_in = direct + drums + reverb
    write_wav(stems / "master_in.wav", master_in, rate)
    final = render(baked["master"], out / "boombap.wav", rate, seconds, source=stems / "master_in.wav")

    lines = [report(name, faded[name], rate) for name in config["tracks"]]
    lines += [report("drum bus", drums, rate), report("reverb", reverb, rate),
              report("master in", master_in, rate), report("final", final, rate)]
    for line in lines:
        print(json.dumps(line))
    write_setup(config, out / "setup.lua")
    sections = {name: round(loudness(final[section_slice(bars, rate)], rate), 1) for name, bars in SECTIONS.items()}
    print(json.dumps({"true_peak_dbtp": round(true_peak(final), 2), "sections_lufs": sections,
                      "seconds": round(len(final) / rate, 2)}))


if __name__ == "__main__":
    main(sys.argv[1])
