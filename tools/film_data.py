"""Build data/film/spectral.json from spektrafilm's film profiles (CC BY-SA 4.0, Andrea Volpato).

Run: python tools/film_data.py <spektrafilm checkout> data/film/spectral.json
Needs numpy and colour-science (for the CIE 1931 observer, standard illuminants and the
Mallett-Yuksel 2019 sRGB reflectance basis). Changes to the profiles are listed in
data/film/CHANGELOG.txt.
"""
import json
import pathlib
import sys

import colour
import numpy as np

SHAPE = colour.SpectralShape(380, 780, 5)
WL = SHAPE.wavelengths


def norm(v):
    v = np.asarray(v, dtype=float)
    return v / (v.sum() / v.size)


def blackbody(t):
    return colour.colorimetry.blackbody_spectral_radiance(WL * 1e-9, t)


def illuminants():
    # Schott KG3 heat-absorbing glass, transmission read off the published curve (Newport / Schott).
    kg3 = np.interp(WL, [380, 420, 500, 560, 600, 630, 660, 690, 720, 750, 780],
                    [0.80, 0.86, 0.88, 0.85, 0.81, 0.74, 0.64, 0.52, 0.38, 0.25, 0.16])
    out = {
        "D50": colour.SDS_ILLUMINANTS["D50"].copy().align(SHAPE).values,
        "D55": colour.SDS_ILLUMINANTS["D55"].copy().align(SHAPE).values,
        "D65": colour.SDS_ILLUMINANTS["D65"].copy().align(SHAPE).values,
        "T": colour.SDS_LIGHT_SOURCES["Incandescent"].copy().align(SHAPE).values,
        "K75P": colour.SDS_LIGHT_SOURCES["Kinoton 75P"].copy().align(SHAPE).values,
        "TH-KG3": blackbody(3400) * kg3,
    }
    return {k: r(norm(v), 5) for k, v in out.items()}


def r(a, d=4, missing=0.0):
    a = np.asarray(a, dtype=float)
    return np.round(np.nan_to_num(a, nan=missing), d).tolist()


def profile(path):
    d = json.loads(path.read_text())
    i, x = d["info"], d["data"]
    assert x["wavelengths"][0] == 380 and len(x["wavelengths"]) == 81, path
    le = np.asarray(x["log_exposure"], dtype=float)
    step = np.diff(le)
    assert np.allclose(step, step[0], atol=1e-6), path
    base = x.get("base_density")
    return {
        "id": i["stock"],
        "name": i["name"],
        "type": i["type"],
        "support": i.get("support", "film"),
        "use": i.get("use", "still"),
        "antihalation": i.get("antihalation"),
        "target_print": i.get("target_print"),
        "reference_illuminant": i.get("reference_illuminant"),
        "viewing_illuminant": i.get("viewing_illuminant"),
        # 81 x 3 each, transposed to 3 x 81
        # Missing samples: no sensitivity (log -10), no density.
        "log_sensitivity": r(np.asarray(x["log_sensitivity"], dtype=float).T, missing=-10.0),
        "dye_density": r(np.asarray(x["channel_density"], dtype=float).T),
        "base_density": r(base if base is not None else np.zeros(81)),
        "log_exposure": [round(float(le[0]), 6), round(float(step[0]), 8), int(le.size)],
        "density_curves": r(np.asarray(x["density_curves"], dtype=float).T),
    }


def main():
    src = pathlib.Path(sys.argv[1]) / "src/spektrafilm/data/profiles"
    stocks = [profile(p) for p in sorted(src.glob("*.json"))]
    cmf = colour.MSDS_CMFS["CIE 1931 2 Degree Standard Observer"].copy().align(SHAPE).values.T
    basis = colour.recovery.MSDS_BASIS_FUNCTIONS_sRGB_MALLETT2019.copy().align(SHAPE).values.T
    out = {
        "about": "Film profiles from spektrafilm by Andrea Volpato (https://github.com/andreavolpato/spektrafilm), "
                 "CC BY-SA 4.0, changed as listed in CHANGELOG.txt. Observer, illuminants and the Mallett-Yuksel 2019 "
                 "basis from colour-science (BSD-3-Clause).",
        "wavelengths": [380, 5, 81],
        "cmf": r(cmf, 6),
        "basis": r(basis, 6),
        "illuminants": illuminants(),
        "stocks": stocks,
    }
    pathlib.Path(sys.argv[2]).write_text(json.dumps(out, separators=(",", ":")))


if __name__ == "__main__":
    main()
