# The visual verification rig

How Strop is run and photographed without a person at the screen. A
headless sway compositor hosts the real app, a script feeds it input,
and grim captures the frame. Nothing should appear on the desktop.

Everything the rig calls (sway, grim, ImageMagick, jq) is in the
flake's dev shell. Build first: the scripts run `target/debug/strop`.

## The scripts

- `scripts/wshot.sh out.png SCALE [doc] [keys…]` takes a screenshot at
  any scale. `WSHOT_MODE=1100x800` sets the window size (sway tiles it
  to fill the output), `WSHOT_FLOAT=WxH` floats it so the client-side
  shadow shows, and `WSHOT_BG=#f4f2ec` gives a light desktop to judge
  that shadow against.
- `scripts/wrun.sh doc [keys…]` runs a script and prints the end of the
  app's output. `WRUN_TAIL` widens that window.
- `scripts/rig-check.sh` is the assertion suite, and it exits non-zero
  on any failure. CI does not run it.
- `scripts/wflip.sh` and `scripts/wmigrate.sh` test scale changes; see
  below.

`wrun.sh` and `wshot.sh` (so `rig-check.sh` too) make their own private
runtime directory. `wflip.sh` and `wmigrate.sh` look for a socket in
`$XDG_RUNTIME_DIR`: **give those two a private one**, or they can find
your live desktop.

## Scripted input

`STROP_SMOKE="keys…"` replays a script through the real dispatch path,
then quits. `STROP_SMOKE_HOLD=1` holds the window open instead and
prints "SMOKE HOLD" to stderr, which is what `wshot.sh` waits for.
Besides keystrokes there are tokens such as `click:X,Y`, `seed:diag`
and `dump:ui`; `crates/strop-app/src/smoke.rs` has them all.

## Never mutate state from a draw pass

The rig's first find, the 2026-06-12 Wayland glyph corruption, was an
`entity.update()` inside a canvas prepaint closure. It re-dirtied the
window mid-draw, and Wayland's frame-callback scheduling then tore the
renderer's per-frame sprite bookkeeping. The rule: NEVER mutate app
state from a draw-pass closure; capture geometry through an
`Rc<RefCell>` instead. It is now machinery: `clippy.toml` bans raw
`Entity::update` and `canvas`, and `draw_guard.rs` asserts the rule at
runtime.

## Why a headless compositor

Wayland desktops don't let one app read another's pixels. The first
rig worked around that by running Strop as an X11 client on the
developer's own session, which stole focus, and a nested headless GNOME
recorded video. Sway replaced both, and the X11 script (`shot.sh`) was
deleted in 2026-12.

## wflip.sh — the scale-flip harness (Phase G)

`scripts/wmigrate.sh` (two outputs, move the window) reproduces the
multi-monitor scale bug class but its captures can't be compared
mechanically — every shot differs legitimately. `scripts/wflip.sh`
turns the repro into a TEST by flipping ONE output's scale mid-session
(`swaymsg "output HEADLESS-1 scale 1"` drives the same wl_surface
buffer-scale path), so captures from equal scales must match:

- Oracle 1: capture at 2x, flip to 1x and back, capture at 2x again —
  same process, same renderer, same scale: any pixel difference is
  state leaked across the flip.
- Oracle 2: the post-flip 1x capture vs a FRESH boot at 1x with the
  same fixture — exactly what a user sees after dragging the window to
  the other monitor.

Determinism is engineered, not hoped for: `STROP_TEST_STILL=1` (in the
app) suppresses cursor blink and freezes rendered timestamps; each boot
gets isolated XDG_STATE_HOME/XDG_CONFIG_HOME; fixtures are re-imported
from `scripts/fixtures/flip-*.md` for every boot (a .strop sibling
would silently lack spans/blocks until a save). Every fixture opens the
palette: the corruption poisons rasterization state, but wrong-size
sprites only SHOW in glyphs shaped fresh after the flip — overlay text
is that surface. Tolerance is WFLIP_AE_TOL (default 50 px of 1.92M;
clean runs measure ≤ 6, corruption measured ~5,600).

Second trophy, courtesy of this harness: the scale-change corruption
was NOT the mixed-paint pattern the first bisect blamed — it's
non-deterministic glyph rasterization in upstream gpui_wgpu (shared
swash ScaleContext state; full story in docs/UPSTREAM-gpui-scale-bug.md,
workaround on the zed fork — docs/gpui-fork.md). The harness also caught
overlays positioning from one-frame-stale geometry after any resize —
on the PLAIN fixture, before the marker bug was even touched.
