# Film data

`spectral.json` holds the film stocks that Develop's **Film stock** section uses (`src/spectral.rs`):
for each film and print paper, the three layers' spectral sensitivities, characteristic curves
(density over log exposure), dye spectral densities and base density.

The profiles are from [spektrafilm](https://github.com/andreavolpato/spektrafilm) by Andrea Volpato,
who built them from the manufacturers' datasheets. They are licensed
[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) (see `SPEKTRAFILM_LICENSE.txt`, kept
as published). Ferrotype's changes are listed in `CHANGELOG.txt`. `spectral.json` is shared under the
same licence.

Rebuild with `python tools/film_data.py <spektrafilm checkout> data/film/spectral.json` (needs numpy
and colour-science).
