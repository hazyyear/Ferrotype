"""Build data/film/spectral.json and data/film/tc.bin from spektrafilm (Andrea Volpato,
https://github.com/andreavolpato/spektrafilm; film profiles and LUTs CC BY-SA 4.0, code GPLv3).

Run: python tools/film_data.py <spektrafilm checkout> data/film
Needs spektrafilm's own Python dependencies (numpy, scipy, colour-science, numba, opt-einsum):
the illuminants, the print materials' fitted curves and the per-film spectral upsampling tables
are made with spektrafilm's code, so that Ferrotype gets exactly what spektrafilm uses.
Changes to the profiles are listed in data/film/CHANGELOG.txt.
"""
import json
import pathlib
import struct
import sys

import numpy as np

# Points per side of the stored spectral upsampling tables, and their log2 range (u16 steps).
TC_N = 128
TC_LOG2 = (-8.0, 8.0)


def r(a, d=4, missing=0.0):
    a = np.asarray(a, dtype=float)
    return np.round(np.nan_to_num(a, nan=missing), d).tolist()


def r_null(a, d=4):
    """Rounded, with missing samples (NaN) kept as null: spektrafilm treats them as opaque."""
    a = np.round(np.asarray(a, dtype=float), d)
    return [[None if np.isnan(v) else float(v) for v in row] for row in a] if a.ndim == 2 else [None if np.isnan(v) else float(v) for v in a]


def main():
    root = pathlib.Path(sys.argv[1]).resolve()
    out_dir = pathlib.Path(sys.argv[2])
    sys.path.insert(0, str(root / "src"))
    import colour
    from spektrafilm.model.illuminants import standard_illuminant
    from spektrafilm.profiles.io import load_profile
    from spektrafilm.utils.fast_interp_lut import apply_lut_cubic_2d
    from spektrafilm.utils.gamut_compression import InputGamutCompressSpec
    from spektrafilm.utils.morph_curves import _evaluate_fitted_density
    from spektrafilm.utils.spectral_upsampling import _illuminant_to_xy, compute_hanatos2025_tc_lut

    shape = colour.SpectralShape(380, 780, 5)
    src = root / "src/spektrafilm/data/profiles"
    stocks, tables = [], []
    for path in sorted(src.glob("*.json")):
        d = json.loads(path.read_text())
        i, x = d["info"], d["data"]
        assert x["wavelengths"][0] == 380 and len(x["wavelengths"]) == 81, path
        le = np.asarray(x["log_exposure"], dtype=float)
        step = np.diff(le)
        assert np.allclose(step, step[0], atol=1e-6), path
        prof = load_profile(i["stock"])
        stage = i.get("stage", "filming")
        if stage == "printing":
            # spektrafilm develops prints with the curves fitted to the datasheet (sums of normal CDFs).
            curves = _evaluate_fitted_density(le, prof.data.density_curves_model, i["type"])
        else:
            curves = np.asarray(x["density_curves"], dtype=float)
        base = x.get("base_density")
        s = {
            "id": i["stock"],
            "name": i["name"],
            "type": i["type"],
            "stage": stage,
            "support": i.get("support", "film"),
            "use": i.get("use", "still"),
            "antihalation": i.get("antihalation"),
            "target_print": i.get("target_print"),
            "reference_illuminant": i.get("reference_illuminant"),
            "viewing_illuminant": i.get("viewing_illuminant"),
            # 81 x 3 each, transposed to 3 x 81. Missing sensitivity: log -10 (none); missing density: null.
            "log_sensitivity": r(np.asarray(x["log_sensitivity"], dtype=float).T, missing=-10.0),
            "dye_density": r_null(np.asarray(x["channel_density"], dtype=float).T),
            "base_density": r_null(base if base is not None else np.zeros(81)),
            "log_exposure": [round(float(le[0]), 6), round(float(step[0]), 8), int(le.size)],
            "density_curves": r(np.asarray(curves, dtype=float).T),
        }
        if stage == "filming":
            # spektrafilm's default exposure (hanatos2025): the scene's chromaticity indexes a table of what each
            # layer sees of the smooth spectrum with that chromaticity (window adaptation on, input gamut
            # compression on), times X+Y+Z. Linear sRGB is first adapted from D65 to the film's reference light.
            a = prof.hanatos2025_adaptation()
            a.apply_window, a.apply_surface, a.spectral_gaussian_blur = True, False, 0.0
            sens = np.nan_to_num(10 ** np.asarray(prof.data.log_sensitivity, dtype=float))
            lut = compute_hanatos2025_tc_lut(sens, a, gamut_compress=InputGamutCompressSpec())
            g = np.linspace(0.0, 1.0, TC_N)
            grid = np.ascontiguousarray(np.stack(np.meshgrid(g, g, indexing="ij"), -1))
            small = apply_lut_cubic_2d(lut, grid)  # spektrafilm's own lookup, sampled on the coarser grid
            assert np.all(small > 0), path
            ixy = _illuminant_to_xy(i["reference_illuminant"])
            m = colour.RGB_to_XYZ(np.eye(3), colourspace="sRGB", apply_cctf_decoding=False, illuminant=ixy,
                                  chromatic_adaptation_transform="CAT16").T
            s["tc"] = len(tables)
            s["tc_in"] = np.round(m, 8).tolist()
            tables.append(small)
        stocks.append(s)

    cmf = colour.MSDS_CMFS["CIE 1931 2 Degree Standard Observer"].copy().align(shape).values.T
    basis = colour.recovery.MSDS_BASIS_FUNCTIONS_sRGB_MALLETT2019.copy().align(shape).values.T
    illum = {k: r(standard_illuminant(k), 5) for k in ["D50", "D55", "D65", "T", "K75P", "TH-KG3"]}
    out = {
        "about": "Film profiles from spektrafilm by Andrea Volpato (https://github.com/andreavolpato/spektrafilm), "
                 "CC BY-SA 4.0, changed as listed in CHANGELOG.txt. Observer, illuminants and the Mallett-Yuksel 2019 "
                 "basis from colour-science (BSD-3-Clause); the enlarger lamp (TH-KG3) and the spectral upsampling "
                 "tables in tc.bin made with spektrafilm's code.",
        "wavelengths": [380, 5, 81],
        "tc_file": {"n": TC_N, "log2": list(TC_LOG2)},
        "cmf": r(cmf, 6),
        "basis": r(basis, 6),
        "illuminants": illum,
        "stocks": stocks,
    }
    (out_dir / "spectral.json").write_text(json.dumps(out, separators=(",", ":")))
    lo, hi = TC_LOG2
    q = [np.clip(np.round((np.log2(t) - lo) / (hi - lo) * 65535), 0, 65535).astype("<u2") for t in tables]
    with open(out_dir / "tc.bin", "wb") as f:
        f.write(b"FTTC" + struct.pack("<III", 1, TC_N, len(tables)))
        for t in q:
            f.write(np.ascontiguousarray(t).tobytes())


if __name__ == "__main__":
    main()
