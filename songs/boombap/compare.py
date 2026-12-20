import json
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from mix import loudness, read_wav, true_peak  # noqa: E402


def main(offline_path, reaper_path):
    offline, rate = read_wav(offline_path)
    rendered, reaper_rate = read_wav(reaper_path)
    length = min(len(offline), len(rendered))
    a, b = offline[:length], rendered[:length]
    difference = np.abs(a - b)
    worst = int(np.argmax(difference.max(axis=1)))
    signal_peak = np.max(np.abs(a))
    residual = np.sqrt(np.mean((a - b) ** 2)) / (np.sqrt(np.mean(a ** 2)) + 1e-30)
    print(json.dumps({
        "rates": [rate, reaper_rate],
        "seconds": [round(len(offline) / rate, 3), round(len(rendered) / reaper_rate, 3)],
        "max_difference": float(difference.max()),
        "max_difference_db_below_peak": round(20 * np.log10(signal_peak / max(difference.max(), 1e-30)), 1),
        "residual_db": round(20 * np.log10(max(residual, 1e-30)), 1),
        "worst_at_seconds": round(worst / rate, 4),
        "reaper_lufs": round(loudness(b, rate), 2),
        "offline_lufs": round(loudness(a, rate), 2),
        "reaper_true_peak": round(true_peak(b), 2),
    }))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
