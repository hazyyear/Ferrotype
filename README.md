# Ferrotype

A lightweight photo editor in Rust, in the style of Lightroom, that also converts film negatives.

## Build and run

Install Rust from https://rustup.rs, then:

```
cargo run --release                 # open the editor
cargo run --release -- ~/Photos     # open a folder (or a single photo)
```

On Linux, building needs the packages `libxkbcommon-dev`, `libgl1-mesa-dev` and `libudev-dev`, and running may need `libxkbcommon-x11-0` and `libgl1`. The release binary ends up at `target/release/ferrotype` (about 90 MB: the film data, lens database and fonts are inside it).

## Command line

The same program works without a window. It prints photos with their saved edits:

```
ferrotype export --out ./out *.NEF                                # full-size JPEGs
ferrotype export --out ./out ~/Photos/2026                        # a folder: subfolders kept as a tree
ferrotype export --size 1080 --quality 85 *.NEF                   # small JPEGs for the web
ferrotype export --short 1080 --max-kb 500 --sharpen screen *.NEF # under 500 KB, sharpened for screens
ferrotype export --hdr --size 2048 *.NEF                          # HDR gain-map JPEGs
ferrotype export --space p3 --tif *.NEF                           # wide-gamut Display P3 TIFFs
ferrotype export --print 8x10 --dpi 300 scans/*.tif               # sized for paper (also 20x30cm)
ferrotype export --out ./out --neg portra400 --tif scans/*.tif    # convert a roll of negatives
ferrotype export --upright vertical *.jpg                         # straighten buildings, then print
ferrotype export --lens --set instagram --watermark "© Me" --meta --roll 12 --name "{roll}-{n}" *.NEF
```

It makes sheets, galleries and merges:

```
ferrotype contact --cols 6 --out roll1.jpg scans/*.tif            # contact sheet of a roll
ferrotype gallery --title "Roll 12" --out ./roll12-web scans/*.tif   # a web gallery to upload anywhere
ferrotype pano --projection cylindrical IMG_1.jpg IMG_2.jpg IMG_3.jpg   # stitch a panorama
ferrotype pano --warp IMG_1.jpg IMG_2.jpg IMG_3.jpg               # stretch the edges to fill the frame
ferrotype hdr IMG_1.NEF IMG_2.NEF IMG_3.NEF                       # merge a bracket into IMG_1-hdr.exr
ferrotype hdr --auto ~/Photos/trip                                # find every bracket and merge each
ferrotype stack IMG_1.NEF IMG_2.NEF IMG_3.NEF                     # focus-stack into IMG_1-stack.exr
```

And it looks after files:

```
ferrotype import --to ~/Photos /media/card                        # copy a memory card into dated folders
ferrotype rename --name "{date}-{camera}-{n}" --dry-run *.NEF     # see what a batch rename would do
ferrotype rename --undo .                                         # put the old names back
ferrotype geotag --gpx walk.gpx --offset +2 *.NEF                 # place photos from a GPX track (camera at UTC+2)
ferrotype lens *.NEF                                              # show the lens profile each photo gets
ferrotype stocks                                                  # list film stock ids
ferrotype ai-setup                                                # download the optional AI denoise
```

`ferrotype --help` lists every option, and `ferrotype export --help` those of one command. FILES can be folders. No file is replaced: a name that is taken gets a number (`IMG_1-2.jpg`). The one exception is a contact sheet you name with `--out`, which replaces the sheet of the last time, but never a photo. The command line is checked before anything starts, so a mistyped option prints nothing. The exit code is 0 when everything worked, 1 when something failed (one bad photo doesn't stop the rest) and 2 when the command line can't be used.

Options of `export`:

- Where and what: `--out DIR` (the current folder when left out), `--tif` (16-bit), `--png`, or `--hdr` for a JPEG with a gain map. JPEG is the default, `--quality 1` to `100` (92).
- Size: `--size N` for the long edge, `--short N` for the short edge, `--mp N` for megapixels, `--print SIZE --dpi N` for paper, `--max-kb N` to keep JPEGs under a size, or `--set instagram|story|portfolio` for a ready-made one.
- Look: `--neg STOCK` converts as that film stock, `--lens` applies the detected lens profile, `--upright auto|level|vertical|full` straightens, `--sharpen screen|matte|glossy[:low|:high]` adds output sharpening, `--space srgb|p3|adobe|prophoto` picks the colour space (all but sRGB are embedded as a profile).
- Marks and details: `--watermark TEXT`, `--logo FILE`, `--meta` writes camera, lens, roll, stock and keywords, `--gps` the location, and `--no-copyright` leaves out your details.
- Names: `--name` takes a pattern with {name} {n} {date} {time} {camera} {lens} {iso} {focal} {aperture} {shutter} {roll} {stock}, where date and time are when the photo was taken. `--roll N` fills in {roll}.
- `--preset NAME` starts from a preset saved in the Print dialog. Other options change it.

## HEIC, graphics cards and tests

HEIC and AVIF use the system's libheif, loaded only when such a file is opened: on Linux install `libheif1` (plus `libheif-plugin-libde265` for HEIC), on macOS `brew install libheif`, on Windows put `libheif.dll` next to ferrotype.exe. JPEG XL is built in.

The tone and colour stage runs on the GPU through wgpu, using Vulkan (AMD, NVIDIA, Intel, integrated graphics and APUs on Linux and Windows), Metal (every Mac, Apple Silicon included) or DirectX 12 (Windows). Without a usable GPU, or if the driver reports an error, it renders on the CPU instead, and Settings, General says which one is in use and lets you switch the graphics card off. `FERROTYPE_GPU=off` turns the GPU off, `FERROTYPE_GPU=force` also accepts software renderers (for testing).

Run the tests with `cargo test`. `gpu_matches_cpu` checks that the GPU shader and the CPU code still give the same picture, so it fails when there is no GPU at all. On a machine without one, install a software GPU (Linux: `mesa-vulkan-drivers`) or set `FERROTYPE_SKIP_GPU_TEST=1`.

## How it looks

The look follows the Ferrotype brand kit (direction F): flat 1 px panels in ink (#141416 base, #1C1C1F panels, #2A2A2E lines) with bone (#ECE8E1) text. There is no accent colour: the selected tab, stock, frame or button is shown by inverting it to ink on bone, so the only coloured pixels are in the photo and the histogram. The fonts are IBM Plex Sans for labels, IBM Plex Mono for section labels and values, and Bricolage Grotesque 700 for the wordmark and empty-state headlines, all bundled (subset) under the SIL Open Font License. The one exception is a dull amber for things that need you, such as edits that could not be saved.

### Icon and logo

`assets/brand/` holds the app icon (`icon.svg`, a light tile; `icon-dark.svg` for light desktops; `icon-small.svg`, a heavier-stroke tile for 16 and 24 px), `ferrotype.ico` (Windows, 16 to 256 px), `ferrotype.icns` (macOS, 32 to 1024 px), PNGs from 16 to 1024 px in `png/`, the bare mark (`mark.svg`, `mark-16.svg`) and the logo lockups (`logo-dark.svg`, `logo-light.svg`, `logo-stacked.svg`) with the wordmark converted to outlines. The window uses the 256 px PNG as its icon, and on Windows `build.rs` embeds `ferrotype.ico` in the .exe.

## What it does

### Opening and browsing

Ferrotype opens most camera RAW formats through `rawler` (CR2, CR3, NEF, ARW, RAF, ORF, RW2, PEF, DNG and more). Bayer RAWs are demosaiced with RCD (the method RawTherapee and darktable use for fine detail without mazes), Fuji X-Trans with an edge-aware colour-difference method, and colours outside sRGB are kept for wide-gamut prints. Clipped highlights are rebuilt from the colours around them before demosaicing (darktable's "inpaint opposed" method) and kept above white, so lowering Exposure or Highlights brings detail back into a blown sky. It also opens JPEG, PNG, TIFF, WebP, BMP, EXR, HDR, JPEG XL, HEIC/HEIF and AVIF. A photo opens by what is in it, so a HEIC that a phone named `.jpg` is fine. RAWs open the way the camera was held. A file that is damaged or was cut short says so.

Photos tagged Display P3, Adobe RGB or ProPhoto keep the colours that sRGB can't hold.

The mouse wheel zooms around the pointer, from fit up to 1600%. The zoom level in the toolbar opens a menu with Fit, Fill and 25% to 400%, and Ctrl/Cmd with +, −, 0 (Fit) and 1 (100%) does the same from the keyboard. The zoom and the spot you look at stay as you go from photo to photo. Tools, Before, Split and 2-up work while zoomed: hold Space and drag to move around with a tool in hand. On a Mac trackpad, pinch zooms, two fingers pan, and scrolling is smooth; a zoomed view sharpens once you stop moving. Hold the mouse on the photo to see the original.

### Menus

File, Edit, Photo, View, Tools and Help sit above the tabs. They hold every command, show its shortcut, and say why when one can't be used right now. A right-click on a frame, on the photo or on a collection gives the commands for just that. With several frames selected, stars, flags, labels, turns, pasted settings and Reset go to all of them, as one step to undo, and each can get a virtual copy.

### Finding photos

The search box in the Library looks at file names, keywords, camera, lens, date, roll notes and film stock. Combine words, leave one out with `-word`, keep a phrase together with quotes, and compare numbers: `iso>=1600`, `focal<35`, `f<2.8`, `stars>=3`, `date>=2026-05`. In the left column, filters show frames by file type, stars, label, picks, rejects, edited, film scans, or no rating or flag yet. Keywords are typed in the Library's right column (comma-separated, and ones used before are suggested) and saved with the photo's edits and in its `.xmp` (dc:subject), so Lightroom, darktable and Bridge see them too. Collections gather photos from any folder: right-click photos and choose Add to collection, or save a search as a smart collection that stays up to date. They are kept in `collections.json` in the settings folder.

### Roll notes

For a folder of film scans, the Library's right column holds what the roll was shot on: camera, lens, film stock, box speed and the speed it was exposed at (push or pull), developer, date and notes, plus aperture, shutter, focal length and a note for each frame. They are saved once per folder as `.ferrotype-roll.json`, written into prints as camera details, used for the `{roll}` and `{stock}` file name tokens, and searchable. Pressing Convert the roll with this film sets up the negative conversion from the stock, with extra contrast for a push.

### Library

The Library is a folder grid with thumbnails (it uses the JPEG embedded in RAW files), adjustable thumbnail size and drag-and-drop. Only the rows on screen are drawn, their thumbnails are made first, and rendered thumbnails are cached, so big folders open and scroll quickly. Photos you've edited are marked with a bone dot. Sort by name, capture time, rating or last edit, either way round. The folder you had open last opens again when you start, others are under File, Open recent, and the folders next to the open one are a click away. A folder is looked at again when you come back to the window, so photos added or removed elsewhere show up.

Select as in a file manager: click, Ctrl/Cmd-click, Shift-click, the arrow keys, Home, End, Page Up and Page Down, any of them with Shift, Ctrl/Cmd+A for all, Esc for one, Enter to open. Ratings, flags, labels, keywords, titles, captions and places go to every selected photo, and Ctrl/Cmd+Z takes them back.

Rate with 0–5, pick with P, reject with X, clear with U, colour-label with 6–9 (Shift+6 purple). Ratings, rejects and labels are written to a standard `photo.xmp` (xmp:Rating, -1 for rejected, and xmp:Label), so Lightroom, darktable, Capture One and Bridge see them. An existing Lightroom .xmp keeps everything else in it, and ratings changed in other apps are read back.

Make a virtual copy (Shift+V) for a second set of edits of the same file. Contact sheet… makes one numbered JPEG of the selected frames or all those shown: choose the frames in a row, black or white paper, and what is written under each.

With several frames selected, Tools merges them into a panorama (Auto, Cylindrical, Spherical or Perspective). It is matched, levelled, exposure-balanced, blended and cropped (or with Fill the edges, stretched at the borders to fill the frame instead of cropping), then saved next to the photos as a 16-bit TIFF. Focus stacking takes several photos of one scene focused at different distances, lines them up (focus breathing included) and keeps the sharpest part of each, saved as a 32-bit EXR next to them. An exposure bracket merges to HDR: aligned, ghost-reduced and saved the same way. Find and merge HDR brackets groups a whole folder by capture time and exposure. Photos that don't belong together are refused, and the message says which.

Stack bursts in the toolbar shows bursts and duplicate shots (near-identical pictures, found from a tiny fingerprint of each photo and its capture time) as one thumbnail with a count; click the count to open or close the stack. Edit in (right-click, or E) renders the photo with its edits to a 16-bit TIFF next to it (`IMG_1-edit.tif`) and opens it in GIMP, Photoshop, Affinity Photo or Krita (found where they are usually installed, or add any program in Settings); save it there and its thumbnail updates.

Geotag from GPX… places photos on the map from a GPX track from a phone, watch or GPS logger: the camera clock's time zone is guessed from the track (or set it in quarter hours), and each photo gets the position the track was at when it was taken. The location shows in the right column with a link to OpenStreetMap; it is saved with the edits and only written into prints when you switch on Location in Print.

Web gallery… makes a folder with `index.html`, the photos (1600, 2048 or 3000 px) and thumbnails, a justified grid with a full-screen viewer (arrow keys, Escape) and captions from the date, roll notes and camera, ready to upload to any web host.

Import… copies photos from a memory card (any drive with a DCIM folder) or another folder into dated folders, renames them from a pattern, can make a second backup copy, checks each copy and skips photos already imported. Edits and .xmp files beside the photos come along. It says what is wrong with a folder before it starts, and shows every photo it brought in when it is done. Watch folder opens new photos as they arrive (from a scanner or a tethered camera) and can apply the current look and film conversion to them.

Rename… names the selected photos from a pattern (the same pieces as in Print, with a live preview). RAW+JPEG pairs stay together, edits, virtual copies and .xmp files move along, collections and roll notes follow, and File, Undo last rename puts the old names back.

### Cull

Cull (C) is a full-screen review at embedded-preview speed. Arrow keys step through, and the next photos are loaded ahead. Go through all frames, or only the unrated, the picks or the rejects; a bar and counts show how far you are. Every frame gets a sharpness score from 0 to 100, shown under the photo. It is based on the crispest 1% of the frame's edges, measured against its own tonal range, so a dark night shot isn't marked soft. It also shows the raw histogram and the share of clipped photosites per channel straight from the sensor data.

- Space, Z or a double-click shows 100%, and F marks the sharpest edges in green.
- Shift+C compares two frames, zoomed and moved together. The up arrow keeps the one on the right as the new one to beat.
- Next frame after marking moves on by itself once you rate or flag. Ctrl/Cmd+Z takes back the last mark and goes back to its frame.
- Skip soft frames scores the whole folder in the background and makes the arrow keys step over frames below a threshold you set.
- Pick the sharpest of each burst finds bursts and near-duplicates, picks the sharpest frame of each and marks the others as rejects; frames you already rated or flagged are left alone.
- After the last frame, a page sums up the roll. Move rejects to `_rejects` moves rejected photos and their edits into a subfolder; nothing is deleted.

### Develop

Develop has the Lightroom slider set. Colour sliders have gradient tracks computed from the same math as the edit itself, sampled 64 times along each track. That covers white balance (Planckian locus), the HSL mixer, colour grading, calibration and negative balance, so the track shows what each value does. Colour grading also has four hue/saturation wheels, and the tone curve has a live plot. Above the settings, the histogram can switch to a waveform (brightness across the photo, left to right), an RGB parade (the three channels side by side) or a vectorscope (colour spread, with the six colour targets and a skin-tone line). An unedited RAW starts from the camera's own look: the first time it opens, Ferrotype matches its tone curve to the JPEG the camera embedded in the file (left out on negatives, which need linear data). A changed section has Reset and an eye: hold the eye to see the photo without that section. Solo mode keeps one section open at a time, and the sections you left open are open next time. The preview shows sharpening, noise reduction and grain too; 1:1 shows them exactly.

- Basic: Bright tones (Standard, or Gentle: AgX, which rolls bright highlights off to white and keeps neon, sunsets and stage light from shifting hue), Temp (reads As shot, then the change from it in Kelvin), Tint (with an eyedropper: click something neutral, or press W, or Auto to neutralise the whole photo), Exposure, Contrast, Highlights, Shadows, Whites, Blacks, Texture, Clarity, Dehaze, Vibrance, Saturation
- Tone curve: point curve for RGB and for red, green and blue separately (click to add a point, drag it, right-click or double-click to remove it, move the ends for the black and white point, hold Shift to go slowly), drawn over the histogram, with a large curve window for fine work and a Brightness only mode (luminosity: contrast without the colour shift), plus the parametric Highlights, Lights, Darks and Shadows
- Colour mixer: Hue / Saturation / Luminance for 8 colours
- Black & white: a grey mixer for the same 8 colours, filter presets (red, orange, yellow, green, blue) and toners (sepia, selenium, gold, cyanotype, platinum). Lightroom presets with ConvertToGrayscale open in this mode.
- Colour grading: Shadows, Midtones, Highlights, Global (hue, sat, lum), Blending, Balance
- Detail: Sharpening (Amount, Radius, Detail, Masking), Noise reduction (Luminance, Detail, Colour), AI denoise (Strength). RAW files start with capture sharpening and colour noise reduction; JPEGs, TIFFs and other finished files start with neither, as in Lightroom.
- AI denoise is optional and not in the app itself: Download AI denoise (or `ferrotype ai-setup`) fetches ONNX Runtime 1.22 from its official PyPI wheel (checksum-verified), the RawNIND UtNet2 model (GPL-3.0, checksum-verified) used on RAW files, and the SCUNet real-noise model (Apache-2.0) used on JPEGs and other processed photos, about 140 MB in all, into the app's data folder. The first run on a photo takes a while on a CPU; the result is cached, so the Strength slider is instant afterwards and prints reuse it. Settings, Storage removes it again.
- Lens corrections: profile corrections from the bundled lensfun database (about 1,500 lenses, CC BY-SA 3.0, see `data/LENSFUN-DATABASE-LICENSE.txt`), found from the photo's camera and lens and correcting distortion, colour fringing and vignetting, with amount sliders and a lens search for manual lenses and film scans. Plus manual Distortion, Vignetting and Defringe.
- Transform: Upright finds the photo's straight lines and fixes them in one click: Level (the horizon), Vertical (converging verticals, for buildings), Full (verticals and horizontals) or Auto (level, plus a gentle vertical fix when the photo clearly needs it). It sets the sliders below, zooming just enough that no empty corners show, so you can fine-tune the result. Guided: draw two to four lines along edges that should be upright or level and Upright solves for exactly those. Vertical, Horizontal, Rotate (auto-zooms to hide corners), Scale, Flip horizontal and vertical, and 90° turns ([ and ]) that carry the crop, spots and masks along
- Crop: choose Crop in the toolbar and drag the corners, the edges or the frame on the photo, or drag outside it to turn. Enter or a double-click keeps the crop, Esc puts the old one back. Aspect presets: Free, 1:1, 4:5, 2:3, 3:2, 16:9 or a custom ratio, and Turn (Shift+X) swaps portrait and landscape. Overlay guides: thirds, grid, golden ratio, diagonals and golden spiral (O steps through them). Straighten by a line: draw along something that should be level or upright and the photo turns to match.
- Heal and clone: choose Heal and click a spot or paint a stroke over a hair or scratch. The app picks a matching source nearby; drag the source outline to choose another, and turn it with Source angle. Heal blends the source's texture into the surrounding colour, Clone copies it as is. Fill rebuilds the area from texture found elsewhere in the photo (content-aware, PatchMatch), which suits larger objects such as a sign or a power line. Avoid marks what Fill must not copy from, and Try another fill makes it again from other matches. Red eye: click an eye and the red pupil is darkened. The wheel or [ and ] size the brush. Right-click a mark to remove it. It works on film scans before inversion. Find dust marks small dark specks (dust on the scan or the sensor) as spots in one go; right-click any that aren't dust.
- Masks: choose Mask, then Linear, Radial or Brush, or a Luminance range, Colour range (pick a colour on the photo) or the whole photo. Each mask has every local setting: white balance, the Basic tone and presence sliders, the colour mixer, a tone curve, sharpening, noise reduction and defringe. Shapes combine with Add, Subtract and Intersect, each can be inverted, and the mask has its own Opacity, an extra Feather and Invert. Auto mask on a brush keeps the stroke to pixels of a similar colour to where you started, so it stops at edges. Drag the handles to adjust. The red overlay shows what's covered and steps aside while you change settings; hide a mask with its dot to compare. Each mask can be renamed, duplicated, inverted and moved. Older gradients and brush masks open as masks.
- Targeted adjustment: choose Target (or press T), pick Curve, Hue, Saturation or Luminance, then press on the photo and drag up or down. It changes the tone-curve regions or colour-mixer bands of the colour under the pointer, so you can darken the sky or warm the skin by dragging on it. Hold Shift for fine steps.
- Colour samplers: choose Sample and click up to 8 points; their RGB values show under the histogram and follow your edits (right-click one to remove it).
- Colour look (LUT): load any 3D `.cube` file and set how strongly it applies.
- Border: black or white frame. Width is set as a % of the long side, and the canvas can be padded to a fixed shape (1:1, 4:5, 9:16, 3:2) for Instagram or a portfolio. An optional caption is set in a band under the photo. The border is included in prints and synced with the other settings.
- Effects: Post-crop vignette (Amount, Midpoint, Roundness, Feather, Highlights), Halation (Amount, Size, Threshold: the red glow around bright lights on film), Grain (Amount, Size, Roughness, and Highlight grain: like real film, grain fades in bright areas). "Match a film stock" sets grain and halation to suit any of the 74 stocks.
- Film-layer emulation: grain and halation can be simulated from the film's layers instead of painted on. Grain types are colour negative, colour slide, chromogenic B&W, cubic silver (Tri-X, HP5) and tabular silver (T-Max, Delta). Each colour layer has a coarse fast and a fine slow sublayer, so grain is coarser in a negative's shadows and finer with more exposure (slides the other way round), and colour film gets colour grain (the Colour slider sets how much). Film-layer halation bounces light off the back of the base into the red layer, and a little into the green. The Remjet backing switch holds it back as on Vision3; turn it off for the strong red-orange glow of CineStill, or of Vision3 with the remjet removed. The research behind it is summarised in `src/film.rs`.
- Film stocks from their datasheets (Develop › Film stock): 20 colour films (Portra, Ektar, Gold, UltraMax, Vision3, Fujifilm C200, Pro 400H, X-Tra, Provia, Velvia, Ektachrome, Kodachrome) develop the photo through each layer's spectral sensitivity, the emulsion's sideways scatter, the characteristic curves and DIR couplers (sharper edges, richer colour), and are then printed on their paper (Portra Endura, Crystal Archive, Kodak 2383 cine print and others) through a dichroic enlarger or viewed as a slide. The colours match spektrafilm's own renderings to about 0.5 ΔE on average on a ColorChecker (tests compare every film with them). Film format (Effects) sets the physical size of grain, halation, scatter and DIR from Super 16 to 8×10. In black and white, "Film sees" picks the film's colour sensitivity (blue-only, orthochromatic, orthopanchromatic, panchromatic, extended red). Film data: [spektrafilm](https://github.com/andreavolpato/spektrafilm) by Andrea Volpato, CC BY-SA 4.0 (see `data/film/`).
- Calibration: Shadows tint, Red/Green/Blue primary hue and saturation
- Chart calibration: photograph or scan an X-Rite ColorChecker 24 (reference values built in) or an IT8.7 chart (open its reference file), drag four markers onto the corner patches and Ferrotype builds a colour profile for that camera or scanner. Profiles keep white where it was, so white balance stays yours; they are saved in `profiles` in the settings folder and picked under Calibration › Profile. A scanner profile is applied before a negative is inverted.
- Camera profile (DCP): Adobe and RawTherapee `.dcp` camera profiles are found where those apps install them (or in `profiles/dcp` in the settings folder, or Load…) and matched to the photo's camera. Their colour tables are applied, and their tone curve too if you switch it on.
- Presets: 29 built in, grouped as Basic, Cinematic, Film and Black & white, plus your own, plus imported Lightroom `.xmp` presets. Rest the pointer on one to see it on the photo. A preset changes only what it sets, so your exposure, white balance and detail settings stay, and Amount, from 0 to 200%, scales it and its masks. Save preset… asks which groups to keep. Your own can be renamed, updated and deleted, with Undo.
- Snapshots are named versions of a photo's settings to come back to. History lists every step by name. Rest the pointer on either to see it on the photo.
- Copy and paste settings, or Paste some… to choose which groups (Ctrl/Cmd+Shift+V). Sync settings… copies them to the selected photos or the whole folder, and can be undone.
- Reset puts the Develop settings back and keeps the rating, keywords and snapshots. Auto sets the Basic tone sliders and Vibrance.
- Before/after, a draggable split view and side-by-side views, a paper preview (Glossy, Lustre, Matte, Fine-art rag, Newsprint) that shows roughly how a print will look, a clipping overlay, the histogram and a filmstrip.

### Scan

Scan is where film comes in, and it has four pages.

Light table opens one scan of a strip, finds its frames (sprocket holes, holder and dense highlights don't fool it), and lets you turn, mirror or skip each frame, and move, resize, draw or remove its box. The film base comes from a gap between frames (or a blank-film shot), dust is marked on every frame at full resolution or cleaned with the scan's infrared channel, and Add frames to roll makes one photo per frame (the scan plus virtual copies) balanced alike. Open the same strip again and the button updates those frames instead of adding new ones.

Capture is for camera scanning: pick the folder your camera or tether app saves to, and each new frame opens converted and cropped to the picture, with quick checks (clipping and film base level, corners against centre sharpness, frame edges, dust count), a Retake button and a counter for a 12, 24, 36 or 72 frame roll.

Roll sheet shows the whole roll: convert the roll with its film, select frames to turn, mirror, crop to the picture or skip, set one film base for the roll, match every frame to a chosen one, even out exposure, clean dust on every frame and rename the roll. Undo takes back the last change to the roll. Roll notes sit beside every page.

The Scan button opens your scanner's own window through TWAIN on Windows (Epson Scan 2 for a Perfection V600 or V850, with its film holders and Digital ICE) and saves each picture into the open folder as a 16-bit TIFF; Epson Scan 2, VueScan and SilverFast can also be opened from here, and their scans open as they land in the folder. Scanner files are read as they were written: an embedded colour profile (the scanner's own, Adobe RGB, ProPhoto, a grey gamma) is applied, untagged raw scans from VueScan and SilverFast are read as linear (Auto / Linear / Gamma per roll when the guess is wrong), the infrared channel of 64-bit RGBI and grey+IR files is found however the TIFF is laid out, and an Epson multi-page TIFF can be split into one file per frame.

Scanner, the fourth page, drives the Epson Perfection V800 and V850 directly, the way VueScan and SilverFast do. It uses the open-source [epscan](https://github.com/grahamsz/epscan) driver, so you need no Epson software, and on Windows no driver swap. Pick the film holder (35 mm strips or slides, medium format, 4×5) and press Preview. Then click the frames you want and set the resolution, noise reduction (each line read 1, 2 or 4 times), passes (the whole frame scanned 2 or 4 times, lined up and averaged, in place of the multi-exposure this scanner has no command for), linear data and an infrared dust pass in the right-hand panel, next to the Scan button. The resolution list marks 6400 ppi as giving no more detail (a lab test measured about 2300 to 2600 ppi of real detail on the V850), and frames bigger than Epson's 14.9 × 23.9 cm infrared limit are scanned without infrared. Focus check scans a small patch at each position of the holder's height feet and shows which was sharpest, since the lens itself doesn't refocus. A progress bar shows how far the scan is. Each frame lands in the roll folder as a 16-bit TIFF (RGBI with infrared, ready for Infrared clean) and opens as it arrives. On Linux the same page runs any scanner that SANE supports, including a V600 through Epson's driver. Preview finds the frames on the scan area, and each chosen frame is scanned at full resolution, linear if you ask, with noise reduction averaging 2 to 8 passes. On Windows the V500, V550 and V600 only answer Epson's own driver, so they use the Scan button on the Light table instead. `FERROTYPE_DEMO_SCANNER=1` shows a pretend V800 to try the page without one.

### Negative

Negative has 74 film stock profiles (Kodak, Fujifilm, CineStill, Ilford, Harman, Lomography, Foma, AgfaPhoto, Rollei, ADOX, ORWO, Reflx Lab, generic C-41/ECN-2/B&W, and E-6 slide). Each shows its box speed and how it is developed, and says when a film has no orange mask or is no longer made. Rest the pointer on a film or a look to see it on the photo; nothing changes until you click. Films this roll or you used lately come first. Only scans that are real negatives (an orange base, or a grey strip) are converted for you, and switching the conversion off lasts. It auto-detects the film base or lets you pick it from the rebate with an eyedropper, and says so when the base it was given is darker than the clearest film. Looks: Neutral, Frontier, Noritsu, Linear. Pick greys: click a dark and a light grey and each colour layer's contrast is matched to them, so shadows and highlights both come out neutral (RawTherapee's way of calibrating a roll); one grey takes out a cast. Balance sliders: density, contrast, cyan–red, magenta–green, yellow–blue, toe, shoulder.

Print works like an enlarger. Paper grade goes from 0 to 5 in half grades, with contrast taken from the ISO R range of multigrade paper; grade 2 is the plain conversion. Print time is in stops, worked out from the frame's own density range, so +1 stop means one stop more light and a darker print. Test strip shows the frame as five bands half a stop apart. Ring-around shows a 3×3 grid of the frame with more red, yellow, green, cyan, blue and magenta, lighter and darker around it; click the one that looks right to use it.

Convert one frame, then Apply to the other frames so the colours of the roll match. Undo takes it back for the whole roll and keeps what you have changed since. The stock you pick fills in the roll notes' Film when it's empty, and a frame converted as a different film from the roll notes says so, with a button to use the roll's. Finding frames, the film base from a blank-film shot, dust and Infrared clean (which removes dust and scratches using the infrared channel that scanners with Digital ICE or iSRD save as a fourth channel in an RGBI TIFF: faint dust is divided out so the grain under it stays, heavy dust and hair are painted over, and it stays off for black-and-white silver film and Kodachrome, which block infrared) all live in Scan, and Negative's Edit in Scan button takes you there. Under My film you can save a conversion as your own stock profile (a small `.ferrostock` file), import one someone shared, or right-click to share or delete it. Shared profiles leave out the film base of your scan, so they work on anyone's roll.

### Print

Print (Ctrl/Cmd+Shift+E) writes files: JPEG (quality 50 to 100, optionally HDR: an Ultra HDR / Adobe gain-map JPEG whose highlights go up to 2 stops brighter on HDR screens and that looks normal everywhere else), 16-bit TIFF or PNG, at full size, a long edge of 4096, 2048 or 1080 px, a custom long edge, short edge or megapixel size, or a paper size (from 4×6 in to 50×70 cm at 240, 300 or 360 dpi, fit or fill). A file-size limit lowers the JPEG quality until each file fits, and output sharpening suits screens, matte or glossy paper. The dialog says how large the files will be. In the Library it prints the selected frames, or all those shown but the rejects. It can include subfolders and keep the folder tree. File, Print with last settings prints again without the dialog.

The files go to a folder you choose once, or into a folder called Prints next to the photos. When a name is taken, Print adds a number (`IMG_1-2.jpg`), replaces the file, or skips the frame, which also carries on a print that was stopped. Replace never touches a file in a folder you print from. A card shows how far a long print is, with Stop, and lists the frames that failed and why.

Presets save all of these settings but the folder under a name (`--preset` on the command line). Sets for sharing make Instagram (1080×1350), Story (1080×1920) and Portfolio (2048 px) versions in one go, each in its own folder. The colour space can be sRGB (web and most labs), Display P3 (wide-gamut screens), Adobe RGB (print workflows) or ProPhoto RGB (16-bit TIFF for further editing), with the ICC profile embedded for all but sRGB. Files can carry a text or logo watermark and get their names from a pattern.

What is written into the file is up to you: your name, copyright, contact and usage terms from Settings, Your details (`{year}` is filled in) with each photo's title and caption, and camera, lens, roll, film stock and keywords. Without those, a print contains pixels only. Serial numbers are never written, and the location only when you switch on Location (GPS).

### Settings and colour

Settings (Edit menu, or Ctrl/Cmd+comma) has the size of the interface, the graphics card, the programs for Edit in, your details, and what the thumbnails and AI denoise take up on the disk.

Under Colour, Screen colour sets the monitor's ICC profile (found automatically on macOS, Windows and from `~/.local/share/icc` on Linux, or pick a file), so wide-gamut screens show colour correctly. The Proof menu in Develop can load a printer ICC profile to soft-proof a print (perceptual or relative intent, paper white simulation) and show what it can't print in grey.

### Your files and edits

Edits never change the original file. They are saved as you work, next to each photo, as `photo.ext.ferrotype.json`.

If they can't be saved, because the disk is full, the folder is read-only or the card was taken out, the top bar says so in amber and keeps trying: the edits stay in memory and are saved once it works again. Closing the window then asks first. Nothing is written into the empty folder a card leaves behind. Files are written whole or not at all, so a crash or a full disk leaves the last good edits in place, and a print that didn't finish is removed.

If an edits file is ever damaged, it is kept as `.ferrotype.json.damaged`, and one that can't be read at all (a locked or offline file) is never written over. When another window, or another computer through a synced folder, edits the same photo at the same time, what it made is kept too, as a snapshot called Changed elsewhere.

Lightroom's settings are read from `photo.xmp`, from `photo.ext.xmp`, or from inside a JPEG, TIFF or DNG, when a photo has no Ferrotype edits yet. The sliders map one to one, but the maths differs, so the result is close and not the same. Crops, turns, curves, colour, ratings, keywords, titles and captions come along; masks and healed spots don't yet. Ferrotype writes only ratings, labels, keywords, titles and captions to the `.xmp` and leaves everything else in it as it was. When one of those changes in either program, the later change wins. One it can't read is left alone.

RAWs open the way the camera was held. Older versions left most of them lying on their side; photos you edited there stay as you left them, turns included.

Healed spots, heal strokes and masks follow the photo when you rotate, straighten or change the lens correction. Paste, presets and sync copy the look but keep each photo's crop and its negative conversion. Use Apply to the other frames in Negative to copy a conversion.

Settings, presets and collections are in `%APPDATA%\ferrotype` on Windows and `~/.config/ferrotype` on a Mac and Linux (Settings, Storage opens the folder). Copy that folder to move them to another computer.

### Shortcuts

Help, Keyboard shortcuts (? or F1) lists every shortcut and has a search. Click a single-key one to change it. A key that is already in use moves to the new command, and the dialog says which one lost it.

| | |
|---|---|
| 0 to 5, P, X, U | stars, pick, reject, no flag |
| 6 to 9, Shift+6 | red, yellow, green, blue, purple label |
| G, C, D, N | Library, Cull, Develop, Negative |
| ← → | previous and next photo (in Develop and Negative with the pointer over the photo) |
| Z, `\`, Y, J | 1:1, before, side by side, clipping |
| R, Shift+X, O | crop, turn the crop ratio, next crop guide |
| Q, M, Shift+M, K | heal, linear mask, radial mask, brush mask |
| T, W | targeted adjustment, white balance picker |
| [ ] | rotate, or size the brush while one is on |
| E, Shift+V, Shift+S | edit in another program, virtual copy, snapshot |
| L, F, Shift+C | hide the panels, focus check, compare two frames |

These stay as they are (Cmd instead of Ctrl on a Mac):

| | |
|---|---|
| Ctrl+Z, Ctrl+Shift+Z | undo, redo. In Library and Cull they undo ratings, labels, words, turns and pastes |
| Ctrl+C, Ctrl+V | copy and paste settings (in Library and Cull, onto the selected photos) |
| Ctrl+Shift+V, Ctrl+Alt+V | choose what to paste, paste the settings of the photo before |
| Ctrl+Shift+S, Ctrl+Shift+R | sync settings, reset the Develop settings |
| Ctrl+O, Ctrl+Shift+I, Ctrl+Shift+E | open a roll, import, print (or Ctrl+P). With Alt too, print with the last settings |
| F2, Ctrl+R | rename, show in the file manager |
| Ctrl+A, Ctrl+D, Ctrl+F | select all, select none, find |
| Ctrl+← →, Ctrl + − 0 1 | previous and next photo, zoom in, out, fit and 100% |
| Ctrl+comma, F11 | Settings, full screen (Ctrl+Cmd+F on a Mac) |
| Esc, Enter | cancel a crop, leave a tool, then the zoom; keep a crop |

On a slider, double-click resets it, Shift makes it move slowly, a click on its value lets you type one, and ← → nudge it.

## Not built yet

- AI subject and sky masks
- RGB (three-colour light) camera scanning
- More of the pipeline on the GPU (geometry, blurs, sharpening and noise reduction still run on the CPU with rayon; LUTs too)
- Markesteijn demosaic for X-Trans (the current method is simpler), and HDR gain-map JPEGs are sRGB only
- The built-in stock profiles are hand-tuned approximations, not measured curves.

## Releases

Push a tag such as `v0.2.0` and GitHub Actions (`.github/workflows/release.yml`) builds a Windows installer (`ferrotype-0.2.0-windows-setup.exe`, per-user install, no admin needed, optional "Open with" entries for photos and RAW files) and a portable zip, a macOS `.dmg` (Apple Silicon, ad-hoc signed: right-click > Open the first time) and a Linux `.tar.gz`, and attaches them to a GitHub release. Running the workflow by hand from the Actions tab builds the same files without a release. Every pull request is built and tested on Linux, Windows and macOS (`ci.yml`); a macOS job that ends as cancelled with no steps in its log only found no free machine, so run it again. The installer script is `packaging/ferrotype.iss` (Inno Setup 6).

## Licence

GPL-3.0-or-later (see `LICENSE`). The epscan scanner driver is MIT. The optional RawNIND model is GPL-3.0 too; SCUNet is Apache-2.0, the bundled fonts are SIL OFL and the lensfun database is CC BY-SA 3.0.
