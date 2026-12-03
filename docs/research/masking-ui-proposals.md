# Masking UI: making "I am editing a mask" obvious

Research and design note (2026-12-04), for the owner's item 8:

> The button for switching from masking to mask-adjusting views is really simple and really
> useful, but it feels hidden. [...] There is no difference in the UI for me to properly and
> easily know that I am editing a mask and not the image. How about changing the whole UI to be
> like Lightroom?

This note proposes three options, from small to "fully Lightroom", and recommends one. Nothing
here is implemented. Prism was read at `9a0d238`. Facts about other apps are marked
**[verified]** when an official page or spec says them, and **[unverified]** when they come
from secondary sources or memory of the app. Adobe's help pages refuse automated fetches
(HTTP 403), so the Lightroom details beyond [masking.md §5](masking.md) are secondary.

---

## 1. Prism today

### 1.1 How the screens work

Code: [masks.rs](../../crates/prism-android/src/masks.rs), wired into
[lib.rs `view`](../../crates/prism-android/src/lib.rs) (`fn view`, around line 7380).

- **Editor → Masks panel.** The Masks cell in the bottom row opens the Masks list
  (`list_panel`). Each mask row has five controls: the name and layer count, show/hide,
  "show in red" (`peek`), **Edit the mask** (`ui:edit`) and **Edit the adjustments**
  (`ui:raw`).
- **Two screens per mask** (`enum Screen { Mask, Adjust }`):
  - **Edit Mask**: header = back, mask name, undo/redo, *switch* (`ui:raw`, "Edit
    adjustments"), overlay toggle, more (⋯). The bottom row is replaced by `layer_row`: a
    Layers cell, then one cell per layer type (Brush, Linear, Radial, Color, Luminance).
    The red overlay is **on** by default (`overlay: screen == Screen::Mask`).
  - **Edit Adjustments**: header = back, mask name, undo/redo, *switch* (`ui:mask`, "Edit
    mask"), overlay toggle, stack. The body is **the normal editor**: the same `tool_bar`,
    the same tool panels, the same stack panel retitled "Adjustments", all writing to
    `Place::Mask(id)`. The overlay is **off** by default.
- Back (or the system back gesture) leaves to the editor with its Masks panel open.

### 1.2 Why it feels hidden and ambiguous

| Problem | Where it comes from |
| --- | --- |
| The switch is one icon among seven in the header, and it looks like every other header button. | `switch_screen_button` is a plain `header_button` between redo and the overlay toggle. |
| Its icon means something else elsewhere: "Edit adjustments" uses `ui:raw`, the RAW panel's icon. | `switch_screen_button`, `list_panel` |
| Edit Adjustments is pixel-for-pixel the editor. The only difference is the header title (the mask's name instead of empty space) and the back arrow. With the overlay off, nothing shows *where* the edits land. | `view` renders `tool_bar` for `Screen::Adjust`; `View.overlay` starts false. |
| You reach a mask's adjustments in two different ways (the Masks list's ⚙ button, or a sub-row in the stack panel). Both land on the same anonymous-looking screen. | `list_panel`, `stack_row` (`masks::open(s, Screen::Adjust, mask)`) |
| A mask's identity (its colour or thumbnail) is never shown. Masks are only names. | `row_main(s, "ui:mask", ...)` |
| Masks start empty ("Empty" in the list), and a first Subtract/Intersect layer needs a warning dialog. | `add_mask`, `first_layer_dialog` |

The model itself is fine and more powerful than Lightroom's: a Prism mask holds a full
ministack of any tools, not a fixed slider set. The problem is presentation. "Mask vs
adjustments" is shown as two separate screens joined by a hidden button, when it should be one
mode in which you can always see what is selected.

---

## 2. What others do

### 2.1 Lightroom mobile

From Adobe's mobile help ([masking.md §5](masking.md) has the verified detail, read through
archived snapshots) plus secondary sources this round:

- **Entry.** A **Masking** tool in the editor's tool strip. Choosing a type in **Create new
  Mask** (Subject, Sky, Brush, Linear, Radial, Color range, Luminance range, ...) creates
  `Mask 1` already holding that component, so a mask is never empty. **[verified]**
- **Masks panel.** Lists masks as **thumbnails**. The selected mask expands to show its
  components, with **Add** and **Subtract** below them. A three-dot **More** menu holds
  Rename, Duplicate, Hide, Delete, and long-press holds Invert. Tapping the mask thumbnail
  returns to the Masks panel. **[verified]** (Adobe help and video transcript via search
  results.)
- **Overlay.** Red by default. The options are **Show always**, Mode (Color overlay, Color
  overlay on B&W, Image on B&W/Black/White, White on Black), Color and Opacity, plus a
  separate **Tool overlay: Show always** for handles. **[verified]** By default the overlay
  appears while you work on a component and fades otherwise. The timing is
  **[unverified]**.
- **Selection drives the bottom area.** **[unverified]**, from using the app, consistent
  with the help pages:
  - With a **mask** selected, the bottom shows that mask's adjustments: the same
    Light/Color/Effects/Detail/... groups as the global editor, but for the mask only.
  - With a **component** selected, the bottom shows that component's controls: Brush
    Size/Feather/Flow plus Erase, gradient feather, range Refine. The overlay is on.

  There is no "switch screen" button. You choose what to edit by choosing *what is
  selected*.
- **Mode signal.** The editor's normal tool strip disappears while you are in Masking. The
  masks panel floats over the photo, mask **pins** (small dots) mark each mask on the photo,
  and a confirm ✓ leaves. **[unverified]** for exact placement on phones.
- **Desktop/Classic.** The same model: a floating Masks panel, pins on the photo, the right
  panel switching to the mask's sliders under a header naming the mask, **Show Overlay**,
  and `Auto Hide Masking Panel`. **[verified]** for the menu entries
  ([Classic masking](https://helpx.adobe.com/lightroom-classic/help/masking.html)). The
  rest is **[unverified]**.

### 2.2 Snapseed

- **Selective.** Control points on the photo. Pinch sets the area, which shows as a **red
  overlay** while you pinch. A vertical swipe picks Brightness/Contrast/Saturation/Structure
  and a horizontal swipe sets the value. **[verified]**
  ([Snapseed help](https://support.google.com/snapseed/answer/6157827?hl=en))
- **Brush / stack brush.** You open a step of the edit stack and **paint where that step
  applies**. An eye toggle shows the painted area in red. There is no separate "mask"
  object: a mask belongs to one adjustment. **[verified]** that masking is reached from the
  stack ("Brush icon opens the masking options" in tutorial text). The exact current UI is
  **[unverified]**.
- **Takeaway.** Snapseed signals the mode with a full-screen takeover. Inside a tool the
  normal bars vanish and only that tool's controls and a ✓/✕ remain.

### 2.3 Others (brief, [unverified] from memory of the apps)

- **Photoshop Express / Lightroom-like apps (VSCO, Darkroom).** A modal "Masks" screen with
  ✕ / ✓ at the corners and a tinted or overlaid photo. Darkroom keeps the overlay always on
  while masking.
- **Common pattern.** Every app makes mask mode *modal*: different bottom chrome, a ✓ to
  commit, and the overlay or pins on the photo. None of them reuses the unchanged global
  editor chrome for "adjust the mask", as Prism's Edit Adjustments does.

---

## 3. Constraints from the concurrent Snapseed-style work (brief B)

The proposals must sit on top of:

- **Bottom bar = pinned tools** (horizontal scroll) + **More** → a sheet with tabs All /
  Light / Color / Effects / Detail / Optics / Geometry / Masking.
- **Drag on the photo adjusts** the open tool's sliders (vertical picks a slider, horizontal
  sets the value). It is disabled during on-canvas interactions (brush, mask handles,
  eyedropper).
- **A single tap on the photo hides or shows all chrome**, except while an on-canvas
  interaction consumes taps.
- The tool drawer is at most about a third of the screen high.

All three options keep these. The pinned bar and More sheet are reused for a mask's
adjustments, so a mask is adjusted with exactly the same tools and gestures as the photo.

---

## 4. Options

### Option A: make the current two screens unmistakable (small)

Keep `Screen::Mask` / `Screen::Adjust`. Change only presentation:

1. **Labelled mode switch.** Replace the header icon with a two-segment control under the
   header: `[ Shape | Adjust ]`, with the current segment filled. It uses the existing
   `segmented_control`.
2. **A mask-mode accent everywhere.** While any mask screen is open, the header gets an
   accent fill and reads `Mask 1 · Adjust` or `Mask 1 · Shape`, and the photo stage gets a
   2 pt accent border. Each mask gets a stable colour from a small palette (by id), also
   shown as a dot in the Masks list, so "which mask" is visible too.
3. **Show where the edits land.** In Adjust, flash the red overlay for about 0.8 s on entry
   and after each drag ends (Lightroom's auto-hide), unless the overlay toggle is on.
4. **Icons.** Stop reusing `ui:raw`: use `ui:sliders` (or similar) for adjustments and
   `ui:mask` for shape, in both the list and the switch.
5. **Masks list.** Turn the two edit buttons into one tap target (the row opens the mask in
   Adjust when it has adjustments, else Shape).

```
┌──────────────────────────────────────┐
│ ←  Mask 1 · Adjust      ↶ ↷  ◉  ☰    │  ← accent-filled header
│ ┌──────────────┬───────────────────┐ │
│ │    Shape     │ ███ Adjust ██████ │ │  ← labelled segmented switch
│ └──────────────┴───────────────────┘ │
│┏━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓│
│┃                                    ┃│  ← accent border on the stage
│┃      photo  (red flash on entry)   ┃│
│┃                                    ┃│
│┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┛│
│ [ Exposure  Curves  WB  HSL ... More ]│  ← brief B's pinned bar, unchanged
└──────────────────────────────────────┘
```

- **Changes:** `masks::header`, a new `mode_switch` row, a stage border in `photo_stage`
  when `s.masks.screen().is_some()`, an overlay flash timer in `Masks`, two icons, and the
  list row.
- **Effort:** small, about 1–2 days including UI tests (header keys change, so
  `masks_tests.rs` assertions on `mask-switch-*` need updating).
- **Leaves:** two screens, a mask that still starts empty, the first-layer dialog, and no
  pins.

### Option B: one Mask mode, selection-driven, the Lightroom model (medium) ← recommended

Merge the two screens into **one Mask mode**. *What is selected* decides what the bottom
shows, as in Lightroom: no switch button exists to be hidden.

**Layout**

```
┌──────────────────────────────────────┐
│ ✕          Masks            ↶ ↷  ✓   │  ← mode header: accent fill, ✓ = done
│┏━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓│
│┃ ╭──────────────────────╮           ┃│
│┃ │ ▣ Mask 1  ▣ Mask 2  ＋│  ◉       ┃│  ← floating mask strip (thumbnails)
│┃ │  ├ ● Brush           │  overlay  ┃│     selected mask expands to its
│┃ │  ├ ⊖ Radial          │           ┃│     layers; ＋Add / －Subtract
│┃ │  └ ＋Add  －Subtract  │           ┃│
│┃ ╰──────────────────────╯           ┃│
│┃              ○ pin                 ┃│  ← pins: one per mask, tap = select
│┃       photo with red overlay       ┃│
│┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┛│
│ ───── bottom depends on selection ── │
│ Mask selected  → [ Exposure WB HSL … More ]   (brief B's pinned bar,
│                    header chip "Mask 1")        edits land in the mask)
│ Layer selected → [ Size  Feather  Flow  ⌫ Erase ]  (shape controls,
│                    overlay forced on)
└──────────────────────────────────────┘
```

**Behaviour**

- **Enter:** the Masks cell (brief B's Masking category) enters Mask mode. With no masks it
  opens the **Create** picker directly (Brush / Linear / Radial / Color / Luminance).
  Picking one creates `Mask N` **with that layer**, so a mask never starts empty and the
  "first layer subtracts" dialog is no longer needed for new masks.
- **Select a mask** (strip thumbnail or pin): the bottom is the normal pinned tool bar + More
  sheet, writing to `Place::Mask(id)`. A chip at the top of the drawer reads `Mask 1 ▸
  Exposure`, so even an open tool panel names its mask. The overlay fades in for about
  0.8 s after selection and after each slider drag, then hides (as in Lightroom). The
  overlay toggle (◉) pins it on.
- **Select a layer** (in the expanded mask): the bottom shows that layer's controls (the
  existing `layer_panel`). The overlay is on. The photo takes one finger for painting or
  handles, and brief B's tap-to-hide and drag-to-adjust are off, as brief B already
  requires for on-canvas interactions.
- **Add / Subtract** under the layers open the type picker, then add the layer in that mode
  (today's `Combine` and `layers_panel` already support this). Intersect stays in the
  layer's own panel.
- **Mask actions** (rename, duplicate, invert, hide, delete): long-press a thumbnail, or ⋯
  in the expanded card. This replaces Edit Mask's "more" menu.
- **Pins:** one small circle per mask at its "centre". Gradients use their handle centre
  (`Engine::handles` already gives it). Brush, colour and luminance masks use the centroid
  of the overlay image the app already renders (`render_overlay`). The app computes this,
  so no engine API is needed. Tapping a pin selects its mask. Pins hide while painting.
- **Leaving:** ✓ (or system back) returns to the photo's editor. ✕ is **not** a cancel. It
  would need a mask-mode undo checkpoint, and history already gives undo. Propose ✓ only,
  plus back. **Owner decision** (Lightroom shows ✓ only on iOS **[unverified]**).
- **The photo's own editor** loses the mask sub-rows' "edit" button routing to a separate
  screen. Tapping a masked entry in the stack enters Mask mode with that mask selected.

**Signals that you are editing a mask** (answers "no difference in the UI"):

1. The header is replaced by the mode header (accent fill, "Masks", ✓). It never looks like
   the editor's header.
2. The floating mask strip is always visible in this mode, with the selected mask
   highlighted (until tap-to-hide hides all chrome).
3. The drawer chip names the mask: `Mask 1 ▸ Exposure`.
4. The overlay flashes after each adjustment, and pins sit on the photo.

**Code impact**

- `masks.rs`: `View.screen: Screen` becomes `View.selected: Selected { Mask, Layer(id) }`.
  `switch_screen_button`, `Screen`, `layer_row` and the `Over::Type` lists go away (the
  strip replaces them). `header` becomes the mode header. A new `strip` view, `pins`, and a
  create picker (reusing the `type_panel` contents). `masks::adjusted()` returns the mask
  whenever Mask mode is open and `Selected::Mask`.
- `lib.rs`: `view` renders the pinned bar (brief B) for `Selected::Mask` and `layer_panel`
  for `Selected::Layer`. `Place` resolution is unchanged (`Place::Mask(id)`).
  `stack_row`'s "edit mask / adjustments" routing collapses to "enter Mask mode with
  selection". The Masks list panel (`list_panel`) is replaced by the strip.
- Tests: `masks_tests.rs` (1634 lines) drives the screens by keys. About half the scenes
  change (switch keys, `layer-tool-*` cells, `mask-layers` list). The scenes in
  `masks::scene` used for screenshots need their modes renamed.
- No public API change: the record format, `Combine`, `MaskStack` and Engine stay as they
  are. `first_layer_dialog` stays only for converting an existing first layer to
  Subtract/Intersect.
- **Effort:** medium, about 4–6 days with tests. It should land **after** brief B merges,
  because it reuses B's pinned bar, More sheet and gesture gating.

### Option C: go fully Lightroom (large)

Option B, plus the parts of Lightroom that change the *model*, not just the UI:

1. **A fixed "mask sliders" panel.** Instead of the pinned tool bar, a selected mask shows
   one panel with Lightroom's local sliders (Temp, Tint, Exposure, Contrast, Highlights,
   Shadows, Whites, Blacks, Texture, Clarity, Dehaze, Hue, Saturation, Sharpness, Noise,
   ...), grouped under Light/Color/Effects/Detail tabs. In Prism this is a new built-in
   **"Local adjustments" tool** auto-added to every new mask. Other tools are still
   addable via More.
2. **Overlay options as settings:** Show always, Mode (colour / colour on B&W / image on
   black / white on black), Colour, Opacity, Tool overlay always. These go in brief B's
   `Settings` struct.
3. **Mask presets / AI selections (Subject, Sky)** belong here in Lightroom. Prism has no
   segmentation model; out of scope, listed for completeness.

```
 Mask selected:
│ Mask 1 ▾                                  ✓ │
│ [ Light ][ Color ][ Effects ][ Detail ]     │  ← one fixed slider panel
│ Exposure   ────────●──────   +0.35          │
│ Contrast   ──────●────────    0             │
│ Highlights ────●──────────  −40             │
```

- **Changes:** everything in B, plus a new built-in tool (a new `tools/<name>/tool.toml`
  and shader; this is new product surface, so **owner decision**), the overlay-mode shader
  variants (`render_overlay` today only does red at 50 %), and settings fields.
- **Effort:** large, about 2–3 weeks. The "Local adjustments" tool alone is a sizeable
  shader and tool.toml, and it duplicates Basic/WB/HSL behaviour.
- **Trade-off:** it is the most familiar to Lightroom users, but it hides Prism's real
  strength (any tool inside a mask) behind More. It also adds a second way to do Exposure.

---

## 5. Recommendation

**Option B**, with A's per-mask colour dot on the strip thumbnails. From C, take only the
overlay settings (Show always / Opacity / Colour) if the owner wants them. Leave the fixed
slider panel out unless the owner wants Lightroom parity over Prism's any-tool masks.

Why:

- It removes the hidden switch rather than decorating it. Selection is the switch, which is
  Lightroom's model and the one users of mobile editors already know.
- It fixes the "nothing tells me I'm in a mask" complaint four ways (mode header, always-on
  strip, drawer chip, overlay flash plus pins).
- It reuses brief B's pinned bar, More sheet and gestures unchanged for mask adjustments, so
  a mask's adjustments behave exactly like the photo's.
- "Create with a type" removes the empty-mask state and most uses of the first-layer
  dialog.
- No public API changes.

If time is short, Option A is a safe stop-gap that B later replaces. It costs little, but
about half of it (the switch and the header text) would be thrown away.

### Decisions for the owner

1. B (recommended), A (stop-gap), or C.
2. Mask mode exit: ✓ only (recommended), or ✓ + ✕ where ✕ reverts everything done in this
   visit (needs a history checkpoint).
3. Must a new mask be created with a first layer (recommended), or keep empty masks?
4. Overlay behaviour when a mask is selected: flash and fade (recommended, Lightroom
   default), or always on, or always off. Expose Lightroom's overlay options in Settings
   now or later?
5. Pins on the photo: yes (recommended) or no.
6. For C only: add a built-in "Local adjustments" tool auto-added to masks?
