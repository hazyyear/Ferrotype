# Film data

`spectral.json` holds the film stocks that Develop's **Film stock** section uses (`src/spectral.rs`):
for each film and print paper, the three layers' spectral sensitivities, characteristic curves
(density over log exposure), dye spectral densities and base density. `tc.bin` holds each camera
film's spectral upsampling table (how much each layer catches of the smoothest spectrum of each
chromaticity). `reference.json` is spektrafilm's own output for test colours, which Ferrotype's tests
compare against.

The profiles and tables are from [spektrafilm](https://github.com/andreavolpato/spektrafilm) by Andrea
Volpato, who built the profiles from the manufacturers' datasheets. They are licensed
[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) (see `SPEKTRAFILM_LICENSE.txt`, kept
as published). Ferrotype's changes are listed in `CHANGELOG.txt`. These files are shared under the
same licence.

Rebuild with `python tools/film_data.py <spektrafilm checkout> data/film` and
`python tools/film_reference.py <spektrafilm checkout> data/film/reference.json` (both need
spektrafilm's Python dependencies: numpy, scipy, colour-science, numba, opt-einsum).
