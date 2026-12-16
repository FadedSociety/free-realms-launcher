# Woodland launcher art

`woodland.svg` is the editable source for the wordmark, controls, rail, vine, paper,
status lights and fallback landscape. These are original vector paths and lettering
using the bundled Lilita One. Each nested SVG uses its output filename stem as its ID.
Render each nested viewport with the shared definitions at its declared size (librsvg
2.58 with Lilita One installed). The launcher bundles the resulting PNGs, not an SVG engine.
The older unused sheets and slice map are not the source for these controls.

## Download companions

`trail_runners.png` is hand-drawn pixel art adapted from the owner-supplied pixie and goblin
references. Each row is eight 40 × 40 transparent frames facing right, feet aligned at the
bottom. Pixie on top, goblin below. The launcher uses nearest-neighbor sampling.

## Play scenery

One backdrop fills the entire window behind the tabs, news, and Play controls. For a motion
build, set `LAUNCHER_FLIGHT` to the absolute path of a silent, looping 24 fps MJPEG
before running `build.ps1`. The launcher embeds it and needs no external player or media files.
Playback pauses while the game runs, on other tabs and when minimized. Unset the variable to
build with the still again. The v0.3.21 release provides `Sacred-Grove.mjpg` separately.
This project-recorded gameplay video is not part of the code license. Free Realms artwork
belongs to its respective owners. Keep recordings outside the Git repository.

Export from a seamless 16:9 video with `ffmpeg -i loop.mp4 -an -vf fps=24,scale=960:540:flags=lanczos -pix_fmt yuvj420p -q:v 5 -c:v mjpeg -f mjpeg flight.mjpg`.
Keep points of interest near the upper center: the viewport crops the sides in narrow windows and
the controls cover the lower third.

`github_mark.png` is GitHub's mark from Primer Octicons 19.15.1 (`mark-github-24.svg`, MIT License, Copyright (c) 2025 GitHub Inc.), rendered white on clear at 96 px; it only links to the launcher's GitHub page.
