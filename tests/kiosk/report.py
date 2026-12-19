# SPDX-License-Identifier: AGPL-3.0-only
"""Summarize paired trials and compare the screenshots outside dynamic text."""

import json
import sys
from pathlib import Path
from statistics import median

from PIL import Image, ImageChops, ImageDraw


def save_diff(root, target, reference, candidate):
    resolution, pair = reference["resolution"], reference["pair"]
    if reference["fixture_sha256"] != candidate["fixture_sha256"]:
        raise RuntimeError(f"Les moteurs n’ont pas rendu la même page au passage {resolution}/{pair}")
    if any(len(row["diff_masks"]) != 3 for row in (reference, candidate)):
        raise RuntimeError("Les trois zones de texte dynamique sont requises pour le diff")

    with Image.open(root / f"{resolution}-{pair}-qt" / "screen.png") as qt, \
         Image.open(root / f"{resolution}-{pair}-{candidate['engine']}" / "screen.png") as other:
        difference = ImageChops.difference(qt, other)
    mask = ImageDraw.Draw(difference)
    for left, top, right, bottom in reference["diff_masks"] + candidate["diff_masks"]:
        mask.rectangle((left - 3, top - 3, right + 3, bottom + 3), fill=(0, 0, 0))
    difference.point(lambda value: min(255, 4 * value)).save(target / f"{resolution}-{pair}.png")


def stats(rows, field, divisor=1):
    values = [[sample[field] / divisor for sample in row["samples"]] for row in rows]
    if any(len(trial) != 5 for trial in values):
        raise RuntimeError("Cinq échantillons de régime stable sont requis à chaque démarrage")
    return median(median(trial) for trial in values), max(max(trial) for trial in values)


def main():
    trials_dir, output_dir = map(Path, sys.argv[1:3])
    expected_pairs = int(sys.argv[3])
    records = [json.loads(path.read_text(encoding="utf-8"))
               for path in sorted(trials_dir.glob("*/measurement.json"))]
    candidates = {row["engine"] for row in records} - {"qt"}
    if len(candidates) != 1 or not candidates <= {"chromium", "webkitgtk"}:
        raise RuntimeError("Un seul moteur candidat doit accompagner la référence Qt")
    (candidate,) = candidates
    diffs = output_dir / "diffs"
    diffs.mkdir()
    lines = [
        "# Pilote du moteur de kiosque sous Xvfb", "",
        f"{expected_pairs} démarrage(s) par moteur et par résolution. Le CPU est rapporté à un cœur.",
        "Les médianes de PSS et de CPU agrègent les médianes par essai. Les maxima couvrent tous les relevés.",
        "",
        "| Résolution | Moteur | Image utile (ms), méd. / max. | PSS (Mio), méd. / max. | CPU (%), méd. / max. |",
        "| --- | --- | ---: | ---: | ---: |",
    ]
    for resolution in ("1280x720", "1920x1080"):
        paired = {engine: sorted((row for row in records if row["engine"] == engine
                                 and row["resolution"] == resolution), key=lambda row: row["pair"])
                  for engine in ("qt", candidate)}
        for engine, rows in paired.items():
            if [row["pair"] for row in rows] != list(range(1, expected_pairs + 1)):
                raise RuntimeError(f"Série incomplète pour {engine} à {resolution}")
            startup = [row["startup_ms"] for row in rows]
            pss_median, pss_max = stats(rows, "pss_kib", 1024)
            cpu_median, cpu_max = stats(rows, "cpu_percent_of_one_core")
            lines.append(f"| {resolution} | {engine} | {median(startup):.1f} / {max(startup):.1f} | "
                         f"{pss_median:.1f} / {pss_max:.1f} | {cpu_median:.2f} / {cpu_max:.2f} |")
        for reference, alternative in zip(paired["qt"], paired[candidate], strict=True):
            save_diff(trials_dir, diffs, reference, alternative)

    lines += [
        "",
        "Les images de différence amplifient les écarts par quatre. Seules les limites de l’horloge, de la date "
        "et du compte à rebours sont masquées. Les captures originales restent disponibles.",
        "",
        "Le pilote mesure la page fictive rendue par chaque moteur en plein écran avec un profil vierge. "
        "L’agent complet, ses états hors ligne, le lecteur web et la validation TLS demandent leurs propres essais.",
    ]
    if candidate == "webkitgtk":
        lines += ["", "Le lanceur WebKitGTK utilise GTK3 et PyGObject. Le démarrage d’un lanceur Wry en Rust reste à mesurer."]
    summary = "\n".join(lines) + "\n"
    (output_dir / "summary.md").write_text(summary, encoding="utf-8")
    print(summary, end="")


if __name__ == "__main__":
    main()
