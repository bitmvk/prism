# Tool hooks in Luau, API 1

A tool package can carry `tool.luau`, a [Luau](https://luau.org) script with the tool's CPU
hooks: on-canvas handles and drags, brush strokes, geometry maps, linked values, and
upgrades of params saved by older versions. Pixel work stays in WGSL
([tool-shaders.md](tool-shaders.md)). Hooks move points and params around. They never touch
pixels.

Code: `crates/prism-luau/src/lib.rs` (VM, limits, hooks, errors) and `values.rs` (value
conversion). Tests: `crates/prism-luau/src/tests.rs`, `crates/prism-tools/tests/luau_*.rs`.
A complete example tool is in [`docs/examples/spotlight`](../examples/spotlight).

## Declaring it

`tool.toml` names the hook API the script is written against:

```toml
[luau]
api = 1
```

The table is required exactly when the package has a `tool.luau`. This app runs API 1
(`LUAU_API` in `crates/prism-core/src/package.rs`). A package naming another version doesn't
install, and a tool source's index lists it as "Needs a newer Prism". The index repeats the
version as `requires.luau`, and install refuses a package whose index entry says otherwise.
Packages with `tool.luau` need package format 2 (`requires.package`).

Adding a hook, a `ctx` field or a `prism` function keeps the version. Changing or removing
anything needs a new one.

## The file

The script returns a table of hooks. A key that isn't a hook below, or a value that isn't a
function, fails the load, and the package isn't installed.

```lua
local hooks = {}

function hooks.handles(p, ctx)
  return { { id = "center", at = p.center, shape = "point" } }
end

function hooks.drag(p, ctx, id, at)
  if id == "center" then p.center = at end
end

return hooks
```

## Hooks

| Hook | Signature | When it fails |
|---|---|---|
| `halo` | `(p, ctx) -> integer` | 0 |
| `inverse`, `forward` | `(p, ctx, pt) -> pt` | the point unchanged |
| `bounds` | `(p, ctx, rect) -> rect` | the rect unchanged |
| `handles` | `(p, ctx) -> {handle}` | no handles |
| `drag` | `(p, ctx, id, pt)`, changes `p` | `p` unchanged |
| `stroke` | `(p, ctx, ev)`, changes `p` | `p` unchanged |
| `on_change` | `(p, ctx, path)`, changes `p` | `p` unchanged |
| `migrate` | `(from, p) -> p` | the instance is skipped |
| `identity` | `(p) -> boolean` | false |
| `bake_size` | `(p, ctx) -> integer` | full resolution |

- `halo`: pixels of context the shader reads around each output pixel. Set it in `tool.toml`
  (`halo = …`) or here, not both.
- `inverse` maps an output position to the input, `forward` the other way (geometry tools).
  `bounds` gives the output frame of an input frame.
- `drag` gets the `id` of the handle being dragged and where it is now.
- `stroke` gets `ev = {phase = "begin" | "move" | "end", at = pt, pressure}`.
- `on_change` runs once after the app writes one value, at `path` (`"band.hue"`,
  `"stops.0"`, 0-based list indices). Its write to `path` itself is dropped.
- `migrate` gets the params saved with tool version `from` and returns them for the current
  version. It is the only hook whose failure has a lasting effect: the instance keeps its
  saved params and the editor skips it, like a missing tool, so old params never reach the
  shader.
- `identity` says the params leave the pixels unchanged though they aren't the defaults.
- `bake_size` is the long edge a bake wants its input at. `bake` itself isn't in this app
  yet, and a script defining it fails to load.

`lens_warp` and `frame_probe` are for compiled built-ins only.

## Values

Positions are in Pt units: fractions of the original photo's long edge, origin at the
frame's top left.

- `pt` is `{x, y}`, `rect` is `{x0, y0, x1, y1}`.
- `ctx` is `{scale, source_size = {w, h}, frame = rect, as_shot = {kelvin, tint} or nil}`.
  `frame` is the tool's input frame (`x0` and `y0` are 0). `ctx` is read-only.
- A handle is `{id, at = pt, shape}`. `shape` is `"point"`, `{line = pt}` (a line from `at`
  to `pt`), `{ellipse = {rx, ry, angle}}` (centred on `at`, angle in degrees) or
  `{rect = rect}`.

`p` is a plain table keyed by param `key`:

| Param kind | In Luau |
|---|---|
| `float`, `int` | number |
| `bool` | boolean |
| `enum` | the option's key, `"as_shot"` |
| `text` | string |
| `color` | `{r, g, b}` |
| `point`, `rect` | `pt`, `rect` |
| `range` | `{lo, hi, feather}` |
| `wheel` | `{hue, sat, lum}` |
| `curve` | array of `pt` |
| `gradient` | array of `{pos, color = {r, g, b}}` |
| `matrix3` | 3 rows of 3 numbers |
| `strokes` | array of `{points = {{at = pt, pressure}}, radius, hardness, flow, erase}` |
| `blob`, `lut3d` | the blob's name or nil, read-only |
| `struct` | a table of its fields |
| `list` | an array of its items |

An enum option's key is its `key` in `tool.toml`, else its label in snake_case
(`"As Shot"` is `as_shot`).

Hooks that change `p` change the table in place. Afterwards the app checks it against the
params in `tool.toml`:

- an unknown key or field fails the call;
- a value of the wrong type fails the call, and so does a fractional `int`, NaN or
  infinity;
- `float` and `int` values out of range are clamped, as a slider would;
- a key or field set to nil takes its default;
- a blob or LUT param can't change.

`migrate` returns the table, checked the same way. Its `p` holds the old version's values,
so keys the new version dropped must be set to nil. Old values convert by their own type;
an enum the new version doesn't have under that key arrives as its 0-based index.

### Numbers

Luau numbers are doubles. Params, `ctx` and points are f32 in the app, and they reach the
script as the double nearest their shortest decimal form: a slider at 0.1 reads `0.1`, so
`p.amount == 0.1` holds. Written back, numbers round to f32.

`prism.f32(x)` rounds `x` to the nearest f32. Rounding after each `+ - * /` gives exactly
what f32 arithmetic gives, which matters when a result lands on an integer edge before
`math.ceil` or `math.floor`. `6 * 0.33333334` is 2.0000000400 as a double but exactly 2 in
f32. The presence halo port (`crates/prism-tools/tests/luau/presence_halo.luau`) uses it to
match the Rust hook on every input.

## The sandbox

Each package has its own Luau VM, so tools can't see each other.

- Libraries: `math`, `string`, `table`, `bit32`, `buffer`, `vector`.
- Base functions: `assert`, `error`, `getmetatable`, `setmetatable`, `ipairs`, `pairs`,
  `next`, `pcall`, `xpcall`, `rawequal`, `rawget`, `rawset`, `rawlen`, `select`,
  `tonumber`, `tostring`, `type`, `typeof`, `unpack`, `_G`, `_VERSION`.
- `prism`: `prism.api` (the API version the package declared) and `prism.f32`.
- Nothing else: no `io`, `os`, `require`, `loadstring`, `debug`, `collectgarbage`,
  `coroutine`, `print`. Globals and libraries are read-only.

Limits:

- 16 MB of memory per VM.
- 20 ms per hook call, and for the script's top level when it loads. A hook still running
  then is stopped.

Hooks run on the app's render and UI threads, one call at a time per tool, so keep them
small. Top-level `local` state persists between calls, but don't rely on it: the VM is
rebuilt whenever the app reloads its tools.

## Errors

A hook that errors, runs out of time or memory, or returns a value of the wrong shape counts
as absent for that call (the table above says what that means). The first error of each
tool in a session shows as a message, `Spotlight: tool.luau:12: attempt to index nil`.
After 5 errors the tool's hooks are off until the app restarts. A failing `migrate` also
skips its instance, as above.

## Built-in tools

Built-ins keep their compiled Rust hooks. If a `builtin.*` package with Rust hooks also has a
`tool.luau`, the Rust hooks win, and the script only has to load. A built-in without Rust
hooks (such as Grain) gets its Luau hooks like any other tool.
