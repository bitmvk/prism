# Plan: tool sources and Luau hooks

Status: step 1 done (sources with data-only tools, branch `tool-sources`); step 2 done (the
Luau runtime with every hook but `bake`, branch `luau-hooks`, section 10); step 3 done
(`bake`, branch `luau-bake`, section 11). The **Decisions** at the end record Vivek's answers to the format
questions.

Decided already:
- A source publishes a `tools.json` index plus one zip per tool, as GitHub release assets.
- `bitmvk/prism` is the default source. The built-in tools stay in this repo and stay
  compiled into the app, so a fresh install works offline.
- The app checks the sources when it opens and shows an Update button. Nothing updates
  on its own.
- An edit that uses a tool the app doesn't have keeps the instance and skips it.
- A downloaded tool can carry `tool.luau` with CPU hooks (this round).

## 1. What a source is

A source is a URL to a `tools.json`. Prism isn't tied to GitHub, so in settings the user
can type any of these:

- `owner/repo` or `github.com/owner/repo`: the app asks the GitHub API for the newest
  release, prereleases included (`GET /repos/{owner}/{repo}/releases?per_page=1`), and reads
  its `tools.json` asset. Prism's own releases are prereleases, so
  `releases/latest/download/…` would miss them.
- `gitlab.com/owner/repo`: the GitLab releases API
  (`GET /api/v4/projects/{owner%2Frepo}/releases?per_page=1`), using the release link
  named `tools.json`.
- `codeberg.org/owner/repo`, or any Forgejo/Gitea host: the Gitea releases API
  (`GET /api/v1/repos/{owner}/{repo}/releases?limit=1`).
- A full `https://…/tools.json` URL: read as is. This covers self-hosted forges and plain
  web hosting.

Each forge is a small resolver from the typed address to the index URL, so adding one
doesn't touch the rest. The packages themselves are WGSL, TOML and Luau, so the same zip
runs on every platform Prism ships on (Android today, desktop later).

The default source is `bitmvk/prism`. It can't be removed, only turned off.

Unauthenticated GitHub API calls are limited to 60 an hour per IP. One call per source on
open, at most once every 6 hours, stays far below that.

## 2. `tools.json`

```json
{
  "format": 1,
  "name": "Prism built-ins",
  "namespace": "builtin",
  "tools": [
    {
      "id": "builtin.grain",
      "rev": 7,
      "name": "Grain",
      "category": "effects",
      "zip": "https://github.com/bitmvk/prism/releases/download/v0.10.150/builtin.grain.zip",
      "sha256": "…",
      "bytes": 18234,
      "requires": { "package": 3, "luau": null, "app": "0.10.150" },
      "notes": "Finer grain at low strength."
    }
  ]
}
```

- `format`: the index format. The app skips an index whose format it doesn't know and
  shows "Needs a newer Prism".
- `namespace`: every tool id in the index must start with `<namespace>.`. Only the
  default source may use `builtin`. Two added sources can't share a namespace; the second
  one is refused when it's added. So a third-party source can't replace a built-in or
  another source's tool.
- `rev`: the release counter of the package, compared to offer updates. It is separate
  from `tool.toml`'s `version`, which stays the params schema version that `migrate`
  keys on. A shader fix bumps `rev` only. (Open question 2.)
- `requires`:
  - `package`: the `tool.toml`/WGSL format version (`PACKAGE_VERSION`, bumped when the
    manifest grammar, the WGSL prelude or the shader contract grows; the shader contract
    has no number of its own).
  - `luau`: the hook API version the tool's `tool.luau` uses, or null without one.
  - `app`: an optional minimum app version, for anything the other two can't express.

  Entries this app can't run are still listed, greyed, with "Needs a newer Prism".
- `sha256` and `bytes`: a download that doesn't match is thrown away. `bytes` is shown
  before downloading.

## 3. The zip

One tool folder, laid out as today plus `tool.luau`:

```
builtin.grain.zip
  tool.toml
  icon.svg
  grain.wgsl
  shared/…        (copied in; see below)
  tool.luau       (optional)
```

`#include "path"` resolves from the package root, so the packaging script copies every
`shared/` file a package includes into its zip. Each zip stands alone.

The app checks a zip before installing it:
- no absolute paths, no `..`;
- under 4 MB unpacked;
- `tool.toml`'s `id` matches the index entry;
- it holds no compiled shader (SPIR-V, DXBC, Metal libraries, by extension or magic number):
  **packages ship readable WGSL source**, a rule of the package format, so anyone can read
  what a tool does before installing it;
- it loads with `ToolDef::from_dir`, and each of its shaders meets the shader contract
  ([tool-shaders.md](../formats/tool-shaders.md)), compiles and takes the loop budget.

A zip that fails any check is not installed, and the error is shown on its row.

## 4. Install and load

- Files go to `<app data>/tools/<namespace>/<id>/<rev>/`. The previous rev stays until the
  next update, so Revert has something to go back to. Revert of a `builtin.*` package with
  no previous rev removes the package, so the compiled-in tool is back.
- At startup the registry loads the compiled-in built-ins, then every installed package.
  An installed `builtin.*` package replaces the compiled-in definition when its
  `(version, rev)` is newer than the compiled-in one's.
- **Compiled-in revs.** The app knows the `rev` of each compiled-in built-in from
  `crates/prism-tools/tools/revs.json`, which the packaging script writes (section 8). The
  default source offers a built-in as an update only when its `rev` is newer than that.
- **Compiled Rust hooks on a downloaded built-in.** `attach_callbacks` attaches by id, so
  a downloaded `builtin.geometry` still gets the Rust geometry hooks. Those hooks belong
  to the app build. When a release changes a built-in's Rust hooks, the packaging script
  sets that tool's `requires.app` to the release version. Older apps then never pair the
  new package with old hooks. Data-only built-ins don't need it.
- Turning a source off or removing it unloads its tools. Built-ins fall back to the
  compiled-in version.

## 5. Edits with tools the app doesn't have

- **Tool missing** (never installed, or its source was removed): the instance stays in the
  edit and the stack, drawn dimmed as "Grain (missing)" (its own name, else the tool's
  last-known name, else the id). Render skips it and validation passes over it. Its row's
  edit button opens a dialog that explains and offers "Install from <source>" when a source
  that is on lists the id. Mask-layer rows get the same treatment. Saving the edit keeps
  the instance and its params as they were.
- **Tool older than the edit** (params `version` newer than the loaded definition, e.g.
  after Revert): the same treatment, labelled "needs a newer Grain".
- **A raw's demosaic** can't be skipped (nothing develops without it): a missing one is
  still a validation error ("unknown tool …").
- **Export** of an edit with skipped tools asks first: the first press of Export shows
  "2 tools are missing and will be left out." in the panel, and the button becomes
  "Export anyway". A Library batch export asks the same in a dialog, counting the tools
  over the selected photos' edits.
- **Re-editable JPEGs** whose embedded edit names an unknown tool open with the edit and
  the tool kept as missing; before, they opened as a plain JPEG.

## 6. Settings: Tool sources page

This page is part of the settings redesign (item 5).

- **List of sources.** Each row shows the name, the URL, the last check time and a switch,
  plus a badge such as "3 updates".
- **A source's page** lists its tools with icon, name, installed rev and available rev.
  Each tool has an Install, Update or Revert button; the page also has "Update all".
  The `notes` text shows under a tool that has an update.
- **Add source**: a field taking `owner/repo` or a URL. Adding shows the index's tools
  first, with a note that tools from other sources run their own code on your photos.
- **Check on open**: in the background, at most every 6 hours, and "Check now" on the page.
  When there are updates, a dot appears on the settings button.

## 7. Luau hooks

### Runtime

- [`mlua`](https://crates.io/crates/mlua) with the `luau`, `vendored` and `send` features.
  The Luau sources are compiled with `cc`, which works with the NDK (Luau is C++:
  `scripts/build-apk.sh` sets `CXX_<target>` and links the static libc++).
- Every package with a `tool.luau` gets its own VM, so tools can't see each other.
- The sandbox:
  - `Lua::sandbox(true)` makes the globals read-only.
  - No `io`, `os`, `require`, `loadstring`, `debug` or `collectgarbage`.
  - Only `math`, `string`, `table`, `bit32`, `buffer`, `vector` and a `prism` table.
- Memory: 16 MB per VM (`set_memory_limit`).
- Time: Luau's interrupt callback stops a hook that runs too long. The limit is 20 ms per
  call for geometry, interaction and params hooks, and 30 s for `bake`.
- Hooks are `Fn + Send + Sync` and get called from render and UI threads. The VM sits
  behind a `Mutex`, with mlua's `send` feature on. These hooks map points and handles,
  never pixels (pixel math stays in WGSL), so lock contention is a non-issue.

### The file

```lua
-- tool.luau
local hooks = {}

function hooks.halo(p, ctx)
  return math.ceil(p.radius * ctx.scale * 3)
end

function hooks.handles(p, ctx)
  return { { id = "center", at = p.center, shape = "point" } }
end

function hooks.drag(p, ctx, id, at)
  if id == "center" then p.center = at end
end

function hooks.migrate(from, p)
  if from < 2 then p.amount = (p.amount or 0) * 100 end
  return p
end

return hooks
```

The module returns a table of hooks. An unknown key or a non-function value fails the
load, and the tool is refused with that error.

### Hooks in API 1

| Hook | Luau signature | Notes |
|---|---|---|
| `halo` | `(p, ctx) -> integer` | |
| `inverse`, `forward` | `(p, ctx, pt) -> pt` | |
| `bounds` | `(p, ctx, rect) -> rect` | |
| `handles` | `(p, ctx) -> {handle}` | `handle = {id, at, shape}`, see Values |
| `drag` | `(p, ctx, id, pt)` | mutates `p` |
| `stroke` | `(p, ctx, ev)` | mutates `p`; `ev = {phase, at, pressure}` |
| `migrate` | `(from, p) -> p` | |
| `on_change` | `(p, ctx, path)` | mutates `p`; `path` is a string like `"curve.points"` |
| `identity` | `(p) -> boolean` | |
| `bake_size` | `(p, ctx) -> integer` | `ctx` is the source at full resolution |
| `bake` | `(input, p, ctx) -> {name = blob}` | see below |

`lens_warp` and `frame_probe` stay Rust-only. They belong to the raw pipeline and read
camera data that isn't exposed here. (Since superseded: `frame_probe` is `probe` in Luau,
and `ctx` has the lens data; see `docs/plans/luau-builtins.md`.) There is no `roi` hook: no tool reads outside its
`halo` yet, and adding a hook later doesn't need a new API version.

### Values

- `p`: a plain table built from `Params`, keyed by param id, with nested groups as nested
  tables. Floats and ints are numbers; bools are booleans; an enum is its option's `key`
  string (an option in `tool.toml` is `"Label"` or `{ key = "as_shot", label = "As Shot" }`,
  and the key defaults to the label in snake_case); colours are `{r, g, b}`; points are
  `{x, y}`. Curves and other lists are arrays of those. Saved edits keep storing an enum
  as its option's index; the key is only how Luau sees it.
- **Write-back.** After a mutating hook, the table is converted back and checked against
  the tool's `ParamSpec`s. Unknown keys and wrong types fail the call. Out-of-range numbers
  are clamped, like a slider would.
- `ctx`: `{scale, source_size = {w, h}, frame = {x0, y0, x1, y1}, as_shot = {kelvin, tint}
  or nil}`, read-only. Lens data, shading and `ToolData` aren't exposed in API 1.
- `pt` is `{x, y}` and `rect` is `{x0, y0, x1, y1}`, in the units the Rust hook gets.
- A handle is `{id, at, shape}`, the fields of Rust's `Handle`. `shape` is `"point"`,
  `{line = pt}` (the far end of a line from `at`), `{ellipse = {rx, ry, angle}}` or
  `{rect = rect}`.

### `bake`

- `input` is an image userdata in working-space linear RGBA. It offers `:size()`,
  `:get(x, y)` and `:rows()`, plus bulk helpers that run in Rust: `prism.blur`,
  `prism.resize`, `prism.histogram`.
- `prism.blob(w, h, channels)` makes an output buffer with `:set(x, y, …)`.
- `bake` returns `{name = blob}`, which becomes the tool's baked textures.
- Interpreted Luau manages roughly tens of millions of simple operations a second. So
  per-pixel loops over a full photo take seconds. The bulk helpers carry the heavy work,
  and `bake_size` keeps the input small.
- **ML from Luau** (in API 1, `bake` only). The calls work at the task level, through the
  app's `MaskRunner`, not on raw tensors:
  - `prism.ml.subject(img, {quality = "fast" | "best", model = id?})` returns an alpha
    blob at the image's size. It runs the mask models the user installed, and the model
    picked in the masks settings unless `model` is given.
  - `prism.ml.matting(img, coarse, {model = id?})` refines a coarse alpha blob. It runs the
    same trimap, tile and guard pipeline as edge refinement (`refine_edges`), with the
    matting file picked in settings unless `model` is given.
  - `prism.ml.models(kind)` lists the installed ids of a kind (`"subject"`, `"matting"`).

  When no model is installed, a call returns `nil, "no subject model installed"`, and the
  tool decides what to do with that. Time spent in these calls doesn't count toward
  `bake`'s 30 s limit; only Luau time does.

### Errors

- A hook that errors or times out counts as "hook absent" for that call: identity
  geometry, zero halo, no handles, unchanged params.
- The first error per tool per session is shown as a toast ("Grain: tool.luau:12:
  attempt to index nil"). After 5 errors, that tool's hooks are off until restart.
- `migrate` is the exception: if it fails, the instance is skipped like a missing tool, so
  bad params never reach a shader.

### Versioning

- The app declares the Luau API versions it supports (`LUAU_API = 1..=1`).
- A package states its version in `tool.toml` (`[luau] api = 1`), and the index repeats it
  as `requires.luau`. `tool.toml` refuses unknown keys, so the `[luau]` table is parsed
  from the step that adds the Luau runtime (section 9), with a `PACKAGE_VERSION` bump.
- **Compatibility rules:**
  - Adding a hook or a `ctx` field doesn't need a new version.
  - Changing or removing something does.
  - The app keeps old versions working as long as it can.

### Built-in tools

Built-ins keep their Rust hooks. Luau is for downloaded tools. (Since superseded:
`docs/plans/luau-builtins.md` moves every built-in's hooks to Luau.)

- **Port check:** one built-in hook gets ported to Luau as a conformance test, to prove the
  API can express real tools. The candidates are `presence`'s halo and `tone_curve`'s
  migrate.
- **Test:** it runs both on the same inputs and expects the same outputs.

## 8. Packaging the default source

`scripts/package-tools.sh <version> [--upload]` runs twice in the local release flow:
dry (no flag) before the APK build, and with `--upload` once the release exists.

1. Zip each tool folder of `crates/prism-tools/tools/` with its included `shared/` files.
   The zips are stored, with sorted entries and fixed timestamps, so the same files always
   give the same sha256.
2. Work out `rev`: the previous release's `rev` (from its `tools.json`, via
   `gh release download`), plus one when the zip's sha256 changed; 1 for a new tool.
3. Set `requires.app` to this release for the built-ins listed in
   `scripts/package-tools-hooks.txt` (a manual list of tools whose Rust hooks changed;
   emptied after each release), and carry it over from the previous release otherwise.
4. Write `dist/tools/<version>/` (the zips and `tools.json`) and
   `crates/prism-tools/tools/revs.json` (the revs the app compiles in, section 4). The dry
   run comes before the APK build so the APK carries this release's revs; commit
   `revs.json` with the release.
5. With `--upload`: `gh release upload` the zips and the index to `v<version>`.

## 9. Steps

1. **Sources with data-only tools:**
   - the index, downloads and checks;
   - install, registry merge and Revert;
   - missing-tool handling;
   - the Tool sources settings page;
   - the packaging script.

   This step needs no Luau.
2. **Luau runtime with every hook except `bake`:**
   - the sandbox and limits;
   - the value conversion;
   - errors;
   - the conformance port of one built-in;
   - a sample third-party tool in `docs/examples/`.
3. **Luau `bake`:** the image userdata, the bulk helpers and `prism.ml`.

Each step ships on its own.

## Decisions (Vivek, 2026-12-08)

1. **Source address:** any forge, not only GitHub. `owner/repo` means GitHub; GitLab and
   Forgejo/Gitea hosts and direct `tools.json` URLs work too (section 1).
2. **`rev`:** a separate release counter next to the params `version`.
3. **Namespaces:** one per source, `builtin` for the default source only, never shared.
4. **Params in Luau:** plain tables, mutated in place and checked on write-back.
5. **ML in `bake`:** in API 1, through `prism.ml` (section 7).
6. **Download checks:** HTTPS plus the index's sha256. Signed indexes can come later if
   third-party sources take off.
7. **Warning on add:** a one-time confirm when adding a source other than the default one.

## 10. Step 2 done (2026-12-09)

The Luau runtime is the `prism-luau` crate; authors' docs are
[tool-luau.md](../formats/tool-luau.md), and `docs/examples/spotlight` is a sample tool.
`PACKAGE_VERSION` is 2. Where the code differs from or adds to section 7:

- **Built-ins with both.** Compiled hooks win for the whole tool: a built-in with Rust
  hooks keeps them, and its package's `tool.luau` only has to load. Built-ins without Rust
  hooks (Grain) get their Luau hooks. Mixing the two per hook would split one tool's
  behaviour across two codebases (`prism_tools::attach_hooks`).
- **f32 numbers.** Params, `ctx` and points are f32 in the app. They reach Luau as the
  double nearest their shortest decimal (0.1, not 0.100000001), and `prism.f32(x)` rounds to
  f32, so a port can do f32 arithmetic exactly. The conformance port, `presence`'s halo,
  needs it: `ceil(6 * 0.33333334 * 3)` is 6 in f32 and 7 in doubles.
- **Write-back details.** A key set to nil takes its default (so `migrate` drops an old key
  by setting it to nil). A fractional `int` fails rather than rounding. Blob and LUT params
  are read-only. In `migrate`, values of keys the new version doesn't have convert by their
  own type, an enum as its 0-based index.
- **`bake`** fails the load until step 3. `lens_warp` and `frame_probe` fail it too, with a
  note that they are for compiled built-ins.
- **`halo`** may be set in `tool.toml` or in `tool.luau`, not both.
- **Migrate failure** is `Skip::MigrateFailed` ("Grain (can't read this edit)"). A failed
  instance keeps its saved version and params; the engine remembers it per photo until the
  record is upgraded again. A raw's demosaic can't be skipped, so a failed one is a
  validation error.
- **Error counts** are per tool id for the whole session (a process-wide table), so a
  reinstalled tool stays off after 5 errors until restart. The app shows each tool's first
  error and a note when its hooks are turned off.
- **Install.** `verify` also refuses a package whose `[luau] api` differs from its index
  entry's `requires.luau`. A `[luau]` table without `tool.luau`, or the reverse, fails the
  load.
- **Load time.** The script's top level gets the same 20 ms as a hook call.

## 11. Step 3 done (2026-12-09)

`bake` with images, the bulk helpers and `prism.ml` (`crates/prism-luau/src/bake.rs`);
authors' docs in [tool-luau.md](../formats/tool-luau.md#bake), and
`docs/examples/subject-vignette` is a sample bake tool. `LUAU_API` stays 1 and
`PACKAGE_VERSION` stays 2: `bake` was always part of API 1 (section 7), and step 2 hasn't
been released, so no app exists that loads API 1 without it. Where the code differs from
or adds to section 7:

- **A second VM for `bake`.** Section 7 assumed hooks never hold the VM for long. A bake
  can take 30 s plus model time, and with one VM the tool's `halo` on the render thread
  would wait for it. So `bake` runs in its own copy of the script, loaded on the first bake;
  top-level state isn't shared between the two.
- **Limits.** The bake VM gets 64 MB (`BAKE_MEMORY_LIMIT`) instead of 16. Pixels live in
  Rust userdata, outside that heap, under their own budget of 512 MB of live images
  (`BAKE_BUFFERS`, the input not counted); when it runs out the VM collects garbage and
  tries again. The clock is paused around the helpers and `prism.ml`, not around the
  cheap per-pixel methods.
- **One image type.** "Image" and "blob" are the same userdata: the input is a 4-channel
  image, `prism.blob(w, h, channels, format?)` makes one, any can be returned. `format`
  (`"u8"`, the default, or `"f32"`) is new: it picks how a returned image is stored
  (`BlobData::U8` or `F32`), so masks stay a quarter of the size in saved edits.
- **Methods beyond the plan's:** `img:channels()` and `img:set_row(y, buffer)`. `rows()`
  yields Luau `buffer`s of f32 samples. Coordinates are 0-based; histogram channels are
  1-based (or `"luma"`).
- **Helper signatures:** `prism.blur(img, sigma)` (three box blurs), `prism.resize(img, w,
  h)` (bilinear up, tent-averaged down), `prism.histogram(img, channel, bins?)` (equal bins
  over 0..1).
- **Results** must be keys of the tool's `blob` params (`lut3d` isn't allowed); anything
  else fails the bake. Bake failures go to the caller, not the toast queue, and don't count
  toward the 5 errors; a tool whose hooks are off doesn't bake.
- **`prism.ml`.** `subject` defaults to `quality = "best"` and runs one pass (the two-pass
  setting is the AI mask tool's). `MaskRunner` gained `subject_models()` and `MaskModels` a
  `subject` field (the settings' default model, refreshed when it changes), which
  `prism-tools` turns into the `prism_luau::Ml` a bake sees (`attach_with`). Model failures
  return `nil, message` like a missing model; bad arguments raise. `matting` on an image
  smaller than every installed tile returns the coarse mask resized, as `refine_edges`
  does.
- **Outside `bake`** every bake function (not only `prism.ml`) raises "… is only available
  in bake".
- **Error lines.** An error raised by a `prism` function now names the calling line
  (`tool.luau:3: …`), in every hook.
- **Done since (section 12):** the editor bakes downloaded tools. Until then only AI mask
  layers called `Engine::bake`.

## 12. Bakes in the editor (2026-12-09)

Every tool with a bake callback, Rust or Luau, bakes through one editor path
(`crates/prism-editor/src/bakes.rs`); authors' docs in
[tool-luau.md](../formats/tool-luau.md#bake). `PACKAGE_VERSION` stays 2 and `LUAU_API` 1:
neither has been released.

- **`bake = "auto" | "manual"` in `tool.toml`** (Vivek's call). It's auto by default when the
  tool has a bake hook, and refused without one. The manifest is read before the hooks
  attach, so `prism_tools::attach_hooks` checks it (`ToolDef::check_bake`).
  `ToolDef::bake_mode` is what applies.
- **Auto** bakes when the instance enters the record and after any param change: on
  release, or after 0.4 s of a still finger mid-drag. Every param change counted until
  `bake_params` (below). An auto answer takes no undo step and lands only on
  the params it baked for. It doesn't retry the params it failed on; a Bake again button
  does.
- **Manual** gets a Bake button in the panel: "Not baked yet", "Settings changed since the
  last bake", and progress with Cancel while it runs. Its answer is an undo step.
- **Fresh or stale:** each blob remembers, for the session, the params signatures it was
  baked for. A blob from before the session (a reopened edit) counts as current, so
  reopening an edit doesn't rerun its bakes.
- **Cancel:** `BakeCtx::cancel` (and `Engine::bake`'s new argument) tells a bake its answer
  isn't wanted; the Luau VM's interrupt stops on it, and a model run through the model
  store stops on the same flag.
- **AI mask layers** moved onto the same path (queue, supersede, errors, timing) as
  `bake = "manual"` built-ins. Auto would change when they run: they bake only on Make mask,
  and changing their model or quality doesn't rerun them. They keep their own panel and
  progress dialog. Their other params (feather, shift edge, contrast) only change how the
  mask renders, so the generic "Settings changed since the last bake" would mislead.
- **`bake_params = ["key", …]` in `tool.toml`** (Vivek's call, 2026-12-09, with the Luau
  speed work): the top-level params whose change makes a bake stale. Absent, every param
  counts; `[]` means the bake reads only the image. Each key must be a param, listed once,
  and like `bake` it needs a bake hook (`ToolDef::check_bake`); `ToolDef::bake_reads` is
  the test. The editor's bake signature hashes only those params, so auto bakes and the
  stale note ignore the others. `docs/examples/subject-vignette` declares `[]`, so Amount
  and Size no longer rerun its model. AI mask layers declare `["model", "quality"]`; their
  panel is unchanged.
