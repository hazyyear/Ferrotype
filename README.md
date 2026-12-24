# Ferrotype

A lightweight photo editor in Rust, in the style of Lightroom, that also converts film negatives.

## Build and run

Install Rust from https://rustup.rs, then:

```
cargo run --release                 # open the editor
cargo run --release -- ~/Photos     # open a folder (or a single photo)
```

On Linux you may need the system packages `libxkbcommon-x11-0` and `libgl1`. The release binary ends up at `target/release/ferrotype` (about 50 MB).

Headless batch export, using each photo's saved edits:

```
ferrotype export --out ./out *.NEF
ferrotype export --size 1080 --quality 85 *.NEF                    # Instagram-sized JPEGs
ferrotype export --out ./out --neg portra400 --tif scans/*.tif   # convert a roll of negatives
ferrotype contact --cols 6 --out roll1.jpg scans/*.tif           # contact sheet of a roll
ferrotype export --hdr --size 2048 *.NEF                         # HDR gain-map JPEGs
ferrotype stocks                                                  # list film stock ids
ferrotype ai-setup                                                # download the optional AI denoise
ferrotype pano --projection cylindrical IMG_1.jpg IMG_2.jpg IMG_3.jpg   # stitch a panorama
ferrotype lens *.NEF                                              # show the lens profile each photo gets
ferrotype export --lens --set instagram --watermark "© Me" --meta --roll 12 --name "{roll}-{n}" *.NEF
ferrotype export --print 8x10 --dpi 300 scans/*.tif               # sized for printing (also 20x30cm)
ferrotype export --out ./out ~/Photos/2026                        # a folder: subfolders kept as a tree
ferrotype rename --name "{date}-{camera}-{n}" --dry-run *.NEF     # preview a batch rename
ferrotype rename --undo .                                         # put the old names back
ferrotype hdr IMG_1.NEF IMG_2.NEF IMG_3.NEF                       # merge a bracket into IMG_1-hdr.exr
ferrotype hdr --auto ~/Photos/trip                                # find every bracket and merge each
ferrotype stack IMG_1.NEF IMG_2.NEF IMG_3.NEF                     # focus-stack into IMG_1-stack.exr
ferrotype geotag --gpx walk.gpx --offset +2 *.NEF                 # place photos from a GPX track (camera at UTC+2)
ferrotype gallery --title "Roll 12" --out ./roll12-web scans/*.tif   # a web gallery to upload anywhere
ferrotype export --upright vertical *.jpg                         # straighten buildings, then export
ferrotype export --space p3 --tif *.NEF                           # wide-gamut Display P3 TIFFs
ferrotype export --short 1080 --max-kb 500 --sharpen screen *.NEF # under 500 KB, sharpened for screens
ferrotype import --to ~/Photos /media/card                       # copy a memory card into dated folders
ferrotype pano --warp IMG_1.jpg IMG_2.jpg IMG_3.jpg              # stretch the edges to fill the frame
```

Export flags: `--lens` applies the detected lens profile, `--set instagram|story|portfolio` uses a ready-made size, `--name` takes a pattern with {name} {n} {date} {time} {camera} {lens} {iso} {focal} {aperture} {shutter} {roll} {stock} (date and time are when the photo was taken), `--meta` writes camera, lens, roll, stock and keywords into JPEGs, TIFFs and PNGs, `--gps` adds the photo's location, `--upright auto|level|vertical|full` straightens before export, `--space srgb|p3|adobe|prophoto` picks the colour space (the profile is embedded), `--watermark TEXT` and `--logo FILE` add a mark, `--print SIZE --dpi N` fits the photo to a paper size, `--short N` and `--mp N` size by the short edge or megapixels, `--max-kb N` keeps JPEGs under a size, `--sharpen screen|matte|glossy[:low|:high]` adds output sharpening, `--preset NAME` uses a saved export preset, and `--no-copyright` leaves out your details.

HEIC and AVIF use the system's libheif, loaded only when such a file is opened: on Linux install `libheif1` (plus `libheif-plugin-libde265` for HEIC), on macOS `brew install libheif`, on Windows put `libheif.dll` next to ferrotype.exe. JPEG XL is built in.

The tone and colour stage runs on the GPU through wgpu, using Vulkan (AMD, NVIDIA, Intel, integrated graphics and APUs on Linux and Windows), Metal (every Mac, Apple Silicon included) or DirectX 12 (Windows). Without a usable GPU, or if the driver reports an error, it renders on the CPU instead, and hovering over Settings in the top bar shows which one is in use. `FERROTYPE_GPU=off` turns the GPU off, `FERROTYPE_GPU=force` also accepts software renderers (for testing).

Run the tests with `cargo test`. `gpu_matches_cpu` checks that the GPU shader and the CPU code still give the same picture, so it fails when there is no GPU at all. On a machine without one, install a software GPU (Linux: `mesa-vulkan-drivers`) or set `FERROTYPE_SKIP_GPU_TEST=1`.

## How it looks

The look follows the Ferrotype brand kit (direction F): flat 1 px panels in ink (#141416 base, #1C1C1F panels, #2A2A2E lines) with bone (#ECE8E1) text. There is no accent colour: the selected tab, stock, frame or button is shown by inverting it to ink on bone, so the only coloured pixels are in the photo and the histogram. The fonts are IBM Plex Sans for labels, IBM Plex Mono for section labels and values, and Bricolage Grotesque 700 for the wordmark and empty-state headlines, all bundled (subset) under the SIL Open Font License. Hold the mouse on the photo to see the original.

### Icon and logo

`assets/brand/` holds the app icon (`icon.svg`, a light tile; `icon-dark.svg` for light desktops; `icon-small.svg`, a heavier-stroke tile for 16 and 24 px), `ferrotype.ico` (Windows, 16 to 256 px), `ferrotype.icns` (macOS, 32 to 1024 px), PNGs from 16 to 1024 px in `png/`, the bare mark (`mark.svg`, `mark-16.svg`) and the logo lockups (`logo-dark.svg`, `logo-light.svg`, `logo-stacked.svg`) with the wordmark converted to outlines. The window uses the 256 px PNG as its icon, and on Windows `build.rs` embeds `ferrotype.ico` in the .exe.

## What it does

### Opening and browsing

Ferrotype opens most camera RAW formats through `rawler` (CR2, CR3, NEF, ARW, RAF, ORF, RW2, PEF, DNG and more). Bayer RAWs are demosaiced with RCD (the method RawTherapee and darktable use for fine detail without mazes), Fuji X-Trans with an edge-aware colour-difference method, and colours outside sRGB are kept for wide-gamut export. Clipped highlights are rebuilt from the colours around them before demosaicing (darktable's "inpaint opposed" method) and kept above white, so lowering Exposure or Highlights brings detail back into a blown sky. It also opens JPEG, PNG, TIFF, WebP, BMP, EXR, HDR, JPEG XL, HEIC/HEIF and AVIF.

The mouse wheel zooms around the pointer, from fit up to 1600%. On a Mac trackpad, pinch zooms, two fingers pan, and scrolling is smooth; a zoomed view sharpens once you stop moving.

### Finding photos

The search box in the Library looks at file names, keywords, camera, lens, date, roll notes and film stock. Combine words, leave one out with `-word`, keep a phrase together with quotes, and compare numbers: `iso>=1600`, `focal<35`, `f<2.8`, `stars>=3`, `date>=2026-05`. Keywords are typed in the Library's right column (comma-separated) and saved in the photo's sidecar and its `.xmp` (dc:subject), so Lightroom, darktable and Bridge see them too. Collections gather photos from any folder: right-click photos and choose Add to collection, or save a search as a smart collection that stays up to date. They are kept in `<config>/ferrotype/collections.json`.

### Roll notes

For a folder of film scans, the Library's right column holds what the roll was shot on: camera, lens, film stock, box speed and the speed it was exposed at (push or pull), developer, date and notes, plus aperture, shutter, focal length and a note for each frame. They are saved once per folder as `.ferrotype-roll.json`, written into exports as camera details, used for the `{roll}` and `{stock}` file name tokens, and searchable. Pressing Convert the roll with this film sets up the negative conversion from the stock, with extra contrast for a push.

### Library

The Library is a folder grid with thumbnails (it uses the JPEG embedded in RAW files), adjustable thumbnail size and drag-and-drop. Only the rows on screen are drawn and rendered thumbnails are cached, so big folders open and scroll quickly. Photos you've edited are marked with a bone dot.

Rate with 0–5, pick with P, reject with X, clear with U, colour-label with 6–9 (Shift+6 purple), and filter by rating or picks. Ratings, rejects and labels are written to a standard `photo.xmp` (xmp:Rating, -1 for rejected, and xmp:Label), so Lightroom, darktable, Capture One and Bridge see them. An existing Lightroom .xmp keeps all its other settings, and ratings changed in other apps are read back.

Right-click a photo for a virtual copy (a second set of edits for the same file). Contact sheet… makes one numbered image of the photos shown. Ctrl/Cmd-click or Shift-click selects several photos; right-click them to export them or merge them into a panorama (Auto, Cylindrical, Spherical or Perspective). The panorama is matched, levelled, exposure-balanced, blended and cropped (or with Fill the edges, stretched at the borders to fill the frame instead of cropping), then saved next to the photos as a 16-bit TIFF. Focus stacking takes several photos of one scene focused at different distances, lines them up (focus breathing included) and keeps the sharpest part of each, saved as a 32-bit EXR next to them.

Stack bursts in the toolbar shows bursts and duplicate shots (near-identical pictures, found from a tiny fingerprint of each photo and its capture time) as one thumbnail with a count; right-click it to open or close the stack. Edit in (right-click, or E) renders the photo with its edits to a 16-bit TIFF next to it (`IMG_1-edit.tif`) and opens it in GIMP, Photoshop, Affinity Photo or Krita (found where they are usually installed, or choose any program once); save it there and its thumbnail updates.

Geotag… places photos on the map from a GPX track from a phone, watch or GPS logger: the camera clock's time zone is guessed from the track (or set it in quarter hours), and each photo gets the position the track was at when it was taken. The location shows in the right column with a link to OpenStreetMap; it is saved with the edits and only written into exports when you switch on Location in Print. Web gallery… makes a folder with `index.html`, the photos (2048 px) and thumbnails, a justified grid with a full-screen viewer (arrow keys, Escape) and captions from the date, roll notes and camera, ready to upload to any web host. Import… (top bar) copies photos from a memory card (any drive with a DCIM folder) or another folder into dated folders, renames them from a pattern, can make a second backup copy, checks each copy and skips photos already imported. Watch folder opens new photos as they arrive (from a scanner or a tethered camera) and can apply the current look and film conversion to them.

### Cull

Cull (C) is a full-screen review at embedded-preview speed. Arrow keys step through, and the next photos are loaded ahead. It shows the raw histogram and the share of clipped photosites per channel straight from the sensor data, a focus check (F) that marks the sharpest edges in green, and 2-up compare (Shift+C). Every frame gets a sharpness score from 0 to 100, shown under the photo. It is based on the crispest 1% of the frame's edges, measured against its own tonal range, so a dark night shot isn't marked soft. Skip soft frames scores the whole folder in the background and makes the arrow keys step over frames below a threshold you set. Pick the sharpest of each burst finds bursts and near-duplicates, picks the sharpest frame of each and marks the others as rejects; frames you already rated or flagged are left alone.

Right-click to rename the selected photos from a pattern (the same tokens as export, with a live preview; RAW+JPEG pairs, sidecars and .xmp files move along, and Undo last rename puts them back), or to merge an exposure bracket to HDR (aligned, ghost-reduced, saved as a 32-bit EXR next to the photos; Find and merge HDR brackets groups a whole folder by capture time and exposure). Move rejects to `_rejects` moves rejected photos and their sidecars into a subfolder; nothing is deleted.

### Develop

Develop has the Lightroom slider set. Color sliders have gradient tracks computed from the same math as the edit itself, sampled 64 times along each track. That covers white balance (Planckian locus), the HSL mixer, color grading, calibration and negative balance, so the track shows what each value does. Color grading also has three hue/saturation wheels, and the tone curve has a live plot. Above the settings, the histogram can switch to a waveform (brightness across the photo, left to right), an RGB parade (the three channels side by side) or a vectorscope (colour spread, with the six colour targets and a skin-tone line). An unedited RAW starts from the camera's own look: the first time it opens, Ferrotype matches its tone curve to the JPEG the camera embedded in the file (left out on negatives, which need linear data). A dot next to a panel's name shows it holds edits.

- Basic: Bright tones (Standard, or Gentle: AgX, which rolls bright highlights off to white and keeps neon, sunsets and stage light from shifting hue), Temp (reads As shot, then the change from it in Kelvin), Tint (with an eyedropper: click something neutral, or press W, or Auto to neutralise the whole photo), Exposure, Contrast, Highlights, Shadows, Whites, Blacks, Texture, Clarity, Dehaze, Vibrance, Saturation
- Tone curve: point curve for RGB and for red, green and blue separately (click to add a point, drag it, double-click to remove it), drawn over the histogram, with a large curve window for fine work and a Brightness only mode (luminosity: contrast without the colour shift), plus the parametric Highlights, Lights, Darks and Shadows
- Colour mixer: Hue / Saturation / Luminance for 8 colours
- Black & white: a grey mixer for the same 8 colours, filter presets (red, orange, yellow, green, blue) and toners (sepia, selenium, gold, cyanotype, platinum). Lightroom presets with ConvertToGrayscale open in this mode.
- Colour grading: Shadows, Midtones, Highlights, Global (hue, sat, lum), Blending, Balance
- Detail: Sharpening (Amount, Radius, Detail, Masking), Noise reduction (Luminance, Detail, Color), AI denoise (Strength). RAW files start with capture sharpening and colour noise reduction; JPEGs, TIFFs and other finished files start with neither, as in Lightroom.
- AI denoise is optional and not in the app itself: Download AI denoise (or `ferrotype ai-setup`) fetches ONNX Runtime 1.22 from its official PyPI wheel (checksum-verified), the RawNIND UtNet2 model (GPL-3.0, checksum-verified) used on RAW files, and the SCUNet real-noise model (Apache-2.0) used on JPEGs and other processed photos, about 140 MB in all, into the app's data folder. The first run on a photo takes a while on a CPU; the result is cached, so the Strength slider is instant afterwards and exports reuse it.
- Lens corrections: profile corrections from the bundled lensfun database (about 1,500 lenses, CC BY-SA 3.0, see `data/LENSFUN-DATABASE-LICENSE.txt`), found from the photo's camera and lens and correcting distortion, colour fringing and vignetting, with amount sliders and a lens search for manual lenses and film scans. Plus manual Distortion, Vignetting and Defringe.
- Transform: Upright finds the photo's straight lines and fixes them in one click: Level (the horizon), Vertical (converging verticals, for buildings), Full (verticals and horizontals) or Auto (level, plus a gentle vertical fix when the photo clearly needs it). It sets the sliders below, zooming just enough that no empty corners show, so you can fine-tune the result. Guided: draw two to four lines along edges that should be upright or level and Upright solves for exactly those. Vertical, Horizontal, Rotate (auto-zooms to hide corners), Scale, Flip, and 90° turns ([ and ]) that carry the crop, spots and masks along
- Crop: choose Crop in the toolbar and drag the corners or move the frame on the photo. Aspect presets: Free, 1:1, 4:5, 2:3, 3:2, 16:9 or a custom ratio, and Turn (Shift+X) swaps portrait and landscape. Overlay guides: thirds, grid, golden ratio, diagonals and golden spiral (O steps through them). Straighten by a line: draw along something that should be level or upright and the photo turns to match.
- Heal and clone: choose Heal and click a spot or paint a stroke over a hair or scratch. The app picks a matching source nearby; drag the source outline to choose another, and turn it with Source angle. Heal blends the source's texture into the surrounding colour, Clone copies it as is. Fill rebuilds the area from texture found elsewhere in the photo (content-aware, PatchMatch), which suits larger objects such as a sign or a power line. Red eye: click an eye and the red pupil is darkened. Right-click a mark to remove it. It works on film scans before inversion. Find dust marks small dark specks (dust on the scan or the sensor) as spots in one go; right-click any that aren't dust.
- Masks: choose Mask, then Linear, Radial or Brush, or a Luminance range, Colour range (pick a colour on the photo) or the whole photo. Each mask has every local setting: white balance, the Basic tone and presence sliders, the colour mixer, a tone curve, sharpening, noise reduction and defringe. Shapes combine with Add, Subtract and Intersect, each can be inverted, and the mask has its own Opacity, an extra Feather and Invert. Auto mask on a brush keeps the stroke to pixels of a similar colour to where you started, so it stops at edges. Drag the handles to adjust, show the red overlay to see what's covered, and hide a mask with its dot to compare. Older gradients and brush masks open as masks.
- Targeted adjustment: choose Target (or press T), pick Curve, Hue, Saturation or Luminance, then press on the photo and drag up or down. It changes the tone-curve regions or colour-mixer bands of the colour under the pointer, so you can darken the sky or warm the skin by dragging on it. Hold Shift for fine steps.
- Colour samplers: choose Sample and click up to 8 points; their RGB values show under the histogram and follow your edits (right-click one to remove it).
- Colour look (LUT): load any 3D `.cube` file and set how strongly it applies.
- Border: black or white frame. Width is set as a % of the long side, and the canvas can be padded to a fixed shape (1:1, 4:5, 9:16, 3:2) for Instagram or a portfolio. An optional caption is set in a band under the photo. The border is included in exports and synced with the other settings.
- Effects: Post-crop vignette (Amount, Midpoint, Roundness, Feather, Highlights), Halation (Amount, Size, Threshold: the red glow around bright lights on film), Grain (Amount, Size, Roughness, and Highlight grain: like real film, grain fades in bright areas). "Match a film stock" sets grain and halation to suit any of the 74 stocks.
- Film-layer emulation: grain and halation can be simulated from the film's layers instead of painted on. Grain types are colour negative, colour slide, chromogenic B&W, cubic silver (Tri-X, HP5) and tabular silver (T-Max, Delta). Each colour layer has a coarse fast and a fine slow sublayer, so grain is coarser in a negative's shadows and finer with more exposure (slides the other way round), and colour film gets colour grain (the Colour slider sets how much). Film-layer halation bounces light off the back of the base into the red layer, and a little into the green. The Remjet backing switch holds it back as on Vision3; turn it off for the strong red-orange glow of CineStill, or of Vision3 with the remjet removed. The research behind it is summarised in `src/film.rs`.
- Film stocks from their datasheets (Develop › Film stock): 20 colour films (Portra, Ektar, Gold, UltraMax, Vision3, Fujifilm C200, Pro 400H, X-Tra, Provia, Velvia, Ektachrome, Kodachrome) develop the photo through each layer's spectral sensitivity, the emulsion's sideways scatter, the characteristic curves and DIR couplers (sharper edges, richer colour), and are then printed on their paper (Portra Endura, Crystal Archive, Kodak 2383 cine print and others) through a dichroic enlarger or viewed as a slide. The colours match spektrafilm's own renderings to about 0.5 ΔE on average on a ColorChecker (tests compare every film with them). Film format (Effects) sets the physical size of grain, halation, scatter and DIR from Super 16 to 8×10. In black and white, "Film sees" picks the film's colour sensitivity (blue-only, orthochromatic, orthopanchromatic, panchromatic, extended red). Film data: [spektrafilm](https://github.com/andreavolpato/spektrafilm) by Andrea Volpato, CC BY-SA 4.0 (see `data/film/`).
- Calibration: Shadows tint, Red/Green/Blue primary hue and saturation
- Chart calibration: photograph or scan an X-Rite ColorChecker 24 (reference values built in) or an IT8.7 chart (open its reference file), drag four markers onto the corner patches and Ferrotype builds a colour profile for that camera or scanner. Profiles keep white where it was, so white balance stays yours; they are saved in `<config>/ferrotype/profiles` and picked under Calibration › Profile. A scanner profile is applied before a negative is inverted.
- Camera profile (DCP): Adobe and RawTherapee `.dcp` camera profiles are found where those apps install them (or in `<config>/ferrotype/profiles/dcp`, or Load…) and matched to the photo's camera. Their colour tables are applied, and their tone curve too if you switch it on.
- Workflow: snapshots (named versions of a photo's settings to come back to), presets (29 built in, grouped as Basic, Cinematic, Film and Black & white; a built-in preset changes only what it sets, so your exposure, white balance and detail settings stay, plus your own, plus imported Lightroom `.xmp` presets, with a Preset amount slider from 0 to 200% that also scales the preset's masks), history with undo and redo, 1:1 view (Z or double-click; drag to move around; it renders in the background so the app stays responsive), copy/paste settings (Paste… and Sync settings… let you choose which groups to copy, Ctrl/Cmd+Shift+V), sync to folder, auto tone (now sets highlights, shadows, contrast and vibrance too), before/after, a draggable split view and side-by-side views, a paper preview (Glossy, Lustre, Matte, Fine-art rag, Newsprint) that shows roughly how a print will look, clipping overlay, histogram, filmstrip

### Scan

Scan is where film comes in, and it has four pages.

Light table opens one scan of a strip, finds its frames (sprocket holes, holder and dense highlights don't fool it), and lets you turn, flip, skip, trim or drag each frame's box. The film base comes from a gap between frames (or a blank-film shot), dust is marked on every frame at full resolution or cleaned with the scan's infrared channel, and Add frames to roll makes one photo per frame (the scan plus virtual copies) balanced alike.

Capture is for camera scanning: pick the folder your camera or tether app saves to, and each new frame opens converted and cropped to the picture, with quick checks (clipping and film base level, corners against centre sharpness, frame edges, dust count), a Retake button and a counter for a 12, 24, 36 or 72 frame roll.

Roll sheet shows the whole roll: select frames to turn, flip, crop to their edges or skip, and set one film base for the roll, match every frame to a chosen one, even out exposure, clean dust on every frame and rename the roll. Roll notes sit beside every page.

The Scan button opens your scanner's own window through TWAIN on Windows (Epson Scan 2 for a Perfection V600 or V850, with its film holders and Digital ICE) and saves each picture into the open folder as a 16-bit TIFF; Epson Scan 2, VueScan and SilverFast can also be opened from here, and their scans open as they land in the folder. Scanner files are read as they were written: an embedded colour profile (the scanner's own, Adobe RGB, ProPhoto, a grey gamma) is applied, untagged raw scans from VueScan and SilverFast are read as linear (Auto / Linear / Gamma per roll when the guess is wrong), the infrared channel of 64-bit RGBI and grey+IR files is found however the TIFF is laid out, and an Epson multi-page TIFF can be split into one file per frame.

Scanner, the fourth page, drives the Epson Perfection V800 and V850 directly, the way VueScan and SilverFast do. It uses the open-source [epscan](https://github.com/grahamsz/epscan) driver, so you need no Epson software, and on Windows no driver swap. Pick the film holder (35 mm strips or slides, medium format, 4×5) and press Preview. Then click the frames you want and set the resolution, noise reduction (each line read 1, 2 or 4 times), passes (the whole frame scanned 2 or 4 times, lined up and averaged, in place of the multi-exposure this scanner has no command for), linear data and an infrared dust pass in the right-hand panel, next to the Scan button. The resolution list marks 6400 ppi as giving no more detail (a lab test measured about 2300 to 2600 ppi of real detail on the V850), and frames bigger than Epson's 14.9 × 23.9 cm infrared limit are scanned without infrared. Focus check scans a small patch at each position of the holder's height feet and shows which was sharpest, since the lens itself doesn't refocus. A progress bar shows how far the scan is. Each frame lands in the roll folder as a 16-bit TIFF (RGBI with infrared, ready for Infrared clean) and opens as it arrives. On Linux the same page runs any scanner that SANE supports, including a V600 through Epson's driver. Preview finds the frames on the scan area, and each chosen frame is scanned at full resolution, linear if you ask, with noise reduction averaging 2 to 8 passes. On Windows the V500, V550 and V600 only answer Epson's own driver, so they use the Scan button on the Light table instead. `FERROTYPE_DEMO_SCANNER=1` shows a pretend V800 to try the page without one.

### Negative

Negative has 74 film stock profiles (Kodak, Fujifilm, CineStill, Ilford, Harman, Lomography, Foma, AgfaPhoto, Rollei, ADOX, ORWO, Reflx Lab, generic C-41/ECN-2/B&W, and E-6 slide). Each shows its box speed and how it is developed, and says when a film has no orange mask or is no longer made. It auto-detects the film base or lets you pick it from the rebate with an eyedropper. Looks: Neutral, Frontier, Noritsu, Linear. Pick greys: click a dark and a light grey and each colour layer's contrast is matched to them, so shadows and highlights both come out neutral (RawTherapee's way of calibrating a roll); one grey takes out a cast. Balance sliders: density, contrast, cyan–red, magenta–green, yellow–blue, toe, shoulder.

Print works like an enlarger. Paper grade goes from 0 to 5 in half grades, with contrast taken from the ISO R range of multigrade paper; grade 2 is the plain conversion. Print time is in stops, worked out from the frame's own density range, so +1 stop means one stop more light and a darker print. Test strip shows the frame as five bands half a stop apart. Ring-around shows a 3×3 grid of the frame with more red, yellow, green, cyan, blue and magenta, lighter and darker around it; click the one that looks right to use it.

Lock the conversion to one frame and apply it to the whole roll so colours match. The stock you pick fills in the roll notes' Film when it's empty, and a frame converted as a different film from the roll notes says so, with a button to use the roll's. Finding frames, the film base from a blank-film shot, dust and Infrared clean (which removes dust and scratches using the infrared channel that scanners with Digital ICE or iSRD save as a fourth channel in an RGBI TIFF: faint dust is divided out so the grain under it stays, heavy dust and hair are painted over, and it stays off for black-and-white silver film and Kodachrome, which block infrared) all live in Scan, and Negative's Edit in Scan button takes you there. Under My stocks you can save a conversion as your own stock profile (a small `.ferrostock` file), import one someone shared, or right-click to share or delete it. Shared profiles leave out the film base of your scan, so they work on anyone's roll.

### Export

Export writes JPEG (quality 50 to 100, optionally HDR: an Ultra HDR / Adobe gain-map JPEG whose highlights go up to 2 stops brighter on HDR screens and that looks normal everywhere else), 16-bit TIFF or PNG, at full size or a long edge of 4096, 2048 or 1080 px, or a print size (paper sizes from 4×6 in to 50×70 cm at 240, 300 or 360 dpi, fit or fill). A custom long edge, short edge or megapixel size, a file-size limit for JPEGs (quality is lowered until it fits) and output sharpening for screen, matte or glossy paper. Export presets save all of this under a name (also `--preset` on the command line). Optional text or logo watermark, file names from a pattern, and camera, lens, roll, film stock and keywords written into JPEG, TIFF and PNG files, along with your name, copyright, contact and usage terms from Settings › Your details (`{year}` is filled in) and each photo's title and caption from the Library's right column. The colour space can be sRGB (web and most labs), Display P3 (wide-gamut screens), Adobe RGB (print workflows) or ProPhoto RGB (16-bit TIFF for further editing), with the ICC profile embedded. Exporting a folder can include its subfolders and keep the folder tree. Export sets make Instagram (1080×1350), Story (1080×1920) and Portfolio (2048 px) versions in one go, each in its own folder. Without those details, exports contain pixels only. Serial numbers are never written, and the location only when you switch on Location (GPS). Exports never replace an existing file: if `IMG_1.jpg` exists (for example the camera JPEG of a RAW+JPEG pair), the export is saved as `IMG_1-2.jpg`.

### Colour management

In Settings, Screen colour sets the monitor's ICC profile (found automatically on macOS, Windows and from `~/.local/share/icc` on Linux, or pick a file), so wide-gamut screens show colour correctly. The Proof menu in Develop can load a printer ICC profile to soft-proof a print (perceptual or relative intent, paper white simulation) and show what it can't print in grey.

### Edits

Edits never change the original file. They are saved next to each photo as `photo.ext.ferrotype.json`. If that file is ever damaged, it is kept as `.ferrotype.json.damaged` rather than overwritten, and one that can't be read at all (a locked or offline file) is never written over. A Lightroom `.xmp` Ferrotype can't read is left as it is. Healed spots, heal strokes and masks follow the photo when you rotate, straighten or change the lens correction. A photo without one but with a Lightroom `photo.xmp` opens with those settings (approximately: the sliders map one to one, but the maths differs). Paste, presets and sync copy the look but keep each photo's crop and its negative conversion. Use Apply to roll to copy a conversion.

### Shortcuts

Every single-key shortcut can be changed with the ? button in the top bar (or press ?) (saved to `~/.config/ferrotype/shortcuts.json`). Defaults: 0–5 stars, P/X/U flags, 6–9 labels, C cull, G library, D develop, Z 1:1, `\` before/after, J clipping, R crop, Q heal, M linear mask, K brush mask, W white balance picker, T targeted adjustment, E edit in another program, [ ] rotate, Shift+V virtual copy, Shift+S snapshot, F focus check, ←/→ next and previous (in Develop and Negative with the pointer over the photo). Fixed: Ctrl/Cmd+Z undo, Ctrl/Cmd+Shift+Z redo, Ctrl/Cmd+C or V copy and paste settings (in Library and Cull, onto the selected photos), Ctrl/Cmd+Shift+V choose what to paste, Ctrl/Cmd+←/→ previous and next photo, Esc to leave a picker, a tool and then 1:1 zoom, Enter to finish a crop. The shortcuts dialog lists these too. On a slider: double-click resets it, and ←/→ nudge it.

## Not built yet (from the research spec)

- AI subject and sky masks
- More of the pipeline on the GPU (geometry, blurs, sharpening and noise reduction still run on the CPU with rayon; LUTs too)
- Markesteijn demosaic for X-Trans (the current method is simpler), and HDR gain-map exports are sRGB only
- The built-in stock profiles are hand-tuned approximations, not measured curves.

## Next lightweight extras

From the research in `research/ferrotype-research.md`: AI subject and sky masks, and RGB (three-colour light) camera scanning.

## Releases

Push a tag such as `v0.2.0` and GitHub Actions (`.github/workflows/release.yml`) builds a Windows installer (`ferrotype-0.2.0-windows-setup.exe`, per-user install, no admin needed, optional "Open with" entries for photos and RAW files) and a portable zip, a macOS `.dmg` (Apple Silicon, ad-hoc signed: right-click > Open the first time) and a Linux `.tar.gz`, and attaches them to a GitHub release. Running the workflow by hand from the Actions tab builds the same files without a release. Every pull request is built and tested on Linux and Windows (`ci.yml`). The installer script is `packaging/ferrotype.iss` (Inno Setup 6).

## Licence

GPL-3.0-or-later (see `LICENSE`). The epscan scanner driver is MIT. The optional RawNIND model is GPL-3.0 too; SCUNet is Apache-2.0, the bundled fonts are SIL OFL and the lensfun database is CC BY-SA 3.0.
