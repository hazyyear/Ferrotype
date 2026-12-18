"""Run spektrafilm itself on the ColorChecker patches and a grey ramp through every camera film, for the
reference test in src/spectral.rs (data/film/reference.json).

Run: python tools/film_reference.py <spektrafilm checkout> data/film/reference.json
Needs spektrafilm's own Python dependencies. Settings: spektrafilm's defaults (hanatos2025 spectral upsampling,
DIR couplers, each film on its own print material, slides viewed directly), with lut_mode on (no grain, no
blur, halation or glare, which need a picture), no auto exposure, linear sRGB in and out, no output gamut
compression.
"""
import json
import pathlib
import subprocess
import sys

import numpy as np

MID = 0.184
PATCHES = [
    [115, 82, 68], [194, 150, 130], [98, 122, 157], [87, 108, 67], [133, 128, 177], [103, 189, 170],
    [214, 126, 44], [80, 91, 166], [193, 90, 99], [94, 60, 108], [157, 188, 64], [224, 163, 46],
    [56, 61, 150], [70, 148, 73], [175, 54, 60], [231, 199, 31], [187, 86, 149], [8, 133, 161],
    [243, 243, 242], [200, 200, 200], [160, 160, 160], [122, 122, 121], [85, 85, 85], [52, 52, 52],
]


def srgb_to_linear(v):
    v = np.asarray(v, dtype=float) / 255.0
    return np.where(v <= 0.04045, v / 12.92, ((v + 0.055) / 1.055) ** 2.4)


def main():
    root = pathlib.Path(sys.argv[1]).resolve()
    sys.path.insert(0, str(root / "src"))
    from spektrafilm import digest_params, init_params
    from spektrafilm.profiles.io import load_profile
    from spektrafilm.runtime.pipeline import SimulationPipeline
    from spektrafilm.runtime.topology import Tap
    from spektrafilm.utils.gamut_compression import OutputGamutCompressSpec

    colours = [list(srgb_to_linear(p)) for p in PATCHES] + [[MID * 2.0 ** s] * 3 for s in range(-6, 7)]
    img = np.array(colours, dtype=float)[None]
    films = {}
    for path in sorted((root / "src/spektrafilm/data/profiles").glob("*.json")):
        info = json.loads(path.read_text())["info"]
        if info.get("stage", "filming") != "filming":
            continue
        prof = load_profile(info["stock"])
        positive = info["type"] == "positive"
        p = init_params(film_profile=info["stock"], print_profile=prof.info.target_print or "kodak_portra_endura")
        p.io.input_color_space = "sRGB"
        p.io.input_cctf_decoding = False
        p.io.output_color_space = "sRGB"
        p.io.output_cctf_encoding = False
        p.io.output_gamut_compress = OutputGamutCompressSpec(algorithm="off")
        p.io.scan_film = positive
        p.debug.lut_mode = True
        p.camera.auto_exposure = False
        out = SimulationPipeline(digest_params(p)).process(img, collect=Tap.RGB_OUT)[0]
        films[info["stock"]] = [[float(f"{v:.6g}") for v in c] for c in out]
    commit = subprocess.run(["git", "-C", str(root), "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()
    out = {
        "about": f"spektrafilm {commit} (Andrea Volpato, GPLv3 code, CC BY-SA 4.0 profiles) run by tools/film_reference.py: "
                 "linear sRGB out of each film's own print (slides viewed directly) for the 24 ColorChecker patches, "
                 "then a grey ramp from 6 stops under mid grey (0.184) to 6 over in 1-stop steps.",
        "colours": colours,
        "films": films,
    }
    pathlib.Path(sys.argv[2]).write_text(json.dumps(out, indent=None, separators=(",", ":")))


if __name__ == "__main__":
    main()
