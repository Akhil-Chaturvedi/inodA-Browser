# Budget baseline

Phase-0 baseline for plan task 0.15, refreshed for the task-1.1 parser swap.
These are host measurements, not claims about unmeasured on-target performance
or memory use.

## Provenance

- **Source state:** task-1.1 follow-up inertness fix (parent commit `958bc2f`):
  html5ever 0.40.1 parser swap, the html5gum builder removed, and the
  script/style/noscript presentation inertness guard applied. The performance
  and memory tables are measured at this state. They supersede
  the task-1.1 tables (measured before the inertness guard, when raw
  script/style/noscript text still shaped, laid out, and drew as page text);
  those rows remain in Git history. The binary-size table was re-measured at
  the task-1.26 ResourceLoader v2 commit (async loader, discovery, stored
  resources): the executable and rlib rows below were re-measured at the
  task-1.10 keyboard-events change (parent commit `f89105b`). The loader also
  adds an additive `resources_ms` stage to `--perf` and a
  `stored_resource_bytes` line to `--mem`; those columns join the
  performance/memory tables at their next refresh, not in this one.
- **Measurement date:** 2026-12-16, local time.
- **Host:** Microsoft Windows 10 Pro.
- **Toolchain:** `rustc 1.93.1 (01f6ddf75 2026-02-11)`.
- **Build:** `cargo build --release --manifest-path inoda-desktop/Cargo.toml --config profile.release.debug=0`.
- **Method:** one warm `--perf` pass over the five cohort-A fixtures in sequence,
  repeated for three passes, plus a separate `--mem` process per fixture. Per-stage
  timing cells record the median of the three passes; execution-rate cells record the
  median rate with its median steady runs/elapsed. Medians are taken per quantity, so
  stage cells do not sum to the total cell and runs/elapsed do not recompute to the
  recorded rate. Byte sizes, counters, and DOM/Taffy estimates are deterministic across
  passes and recorded exactly. Each pass's execution loop ran for two seconds after the
  warm run, with complete fresh-DOM parse/style/layout/draw iterations and only the
  bundled font database shared. Memory collection is opt-in for `--mem` and is excluded
  from `--perf`. Tables round timings to 0.01 ms and rates to 0.01; byte sizes and
  counters are exact.

This refresh supersedes the task-0.15 baseline (last refreshed at commit `5f21a3d`)
after the html5ever parser swap and the `string_cache` 0.11 / `phf` 0.14 bumps. The
prior measurements remain in Git history, not in this table.

**Provenance labels:** `measured` means observed from an artifact, command, or OS API.
`estimate` means a formula or target-envelope assumption with documented exclusions.
Single-run host timings are not statistically stabilized benchmark results.

## Target envelope

| Quantity | Value | Provenance |
|---|---:|---|
| Physical RAM | 128 MB | estimate: Unisoc SL8521E-class product envelope |
| Usable RAM | about 32 MB | estimate: owner-supplied target allowance, not measured here |
| Logical viewport | 240 x 320 | measured: desktop constants and layout calls |
| Input | T9 keypad, no touch | estimate: product envelope; desktop input is not the target input |

No target board measurement exists yet. Desktop RSS below the usable-RAM estimate does
not establish on-target fit, and no numeric binary-size ceiling is set by Phase 0.

## Binary size

| Artifact | Bytes | MiB | Provenance |
|---|---:|---:|---|
| `inoda-desktop/target/release/inoda-desktop.exe` | 6,875,136 | 6.557 | measured file size |
| `inoda-desktop/target/release/deps/libinoda_core-3d538c5596b1a057.rlib` | 4,649,322 | 4.434 | measured file size |

Compared with the pre-swap baseline, the executable grew by 491,008 bytes (8.6%) and the
engine rlib by 153,748 bytes (4.0%): html5ever/markup5ever/tendril/web_atoms replaced
html5gum, and `string_cache` 0.11 / `phf` 0.14 replaced 0.9/0.11. Removing the retired
html5gum builder in task 1.2 trimmed the rlib, and the inertness guard added back
512 exe / 7,742 rlib bytes. The task-1.26 ResourceLoader v2 (async trait,
discovery/scheduler state, stored-resource storage, and the shell's file loader)
added 24,576 exe (0.40%) and 74,060 rlib (1.84%) bytes over the inertness-fix rows.
The task 1.4-1.6 events/input batch (events.rs event state, the phased dispatcher and
listener registries, the focus model with the `visibility` computed field, and the
shell's input wiring) added 19,456 exe (0.31%) and 144,676 rlib (3.53%) bytes over the
task-1.26 rows.
Task 1.7 (scroll state, render translation plumbing, the scroll JS natives and
polyfill, and the shell's scroll wiring) added 6,656 exe (0.11%) and 62,030 rlib
(1.46%) bytes over the task-1.6 rows. A like-for-like engine-only rebuild (clean
HEAD worktree vs this tree, same toolchain) measures the engine rlib delta at
+32,302 bytes (+0.76%); the remainder of the row delta is rebuild drift since the
task-1.6 measurement, not this task.
Task 1.8 (the `window` object: the alias polyfill, window-level listener
registries, the super-root dispatch endpoints, `dispatch_window_event`, the
`location`/viewport/`devicePixelRatio` natives and polyfill, the
`NavigationHal` contract, and the `Document::url`/`device_pixel_ratio` state)
added 4,608 exe (0.07%) and 82,130 rlib (1.91%) bytes over the task-1.7 rows.
The rlib row delta is the raw row delta without a like-for-like refinement
this time: the second clean-target rebuild the task-1.7 protocol used did not
fit on the build disk, so rebuild drift since the task-1.7 measurement is not
separated out; the exe delta (0.07%) bounds the real code addition at the
sub-0.1% scale the window surface implies.
Task 1.9a (the runtime attach pipeline: `JsEngine::attach` with
snapshot-then-execute inline script boot, the readyState/scripting document
state, the `document.write` no-ops, the node-identity listener stores, the
noscript scripting flag threading, the shell's `NavigationHal`
implementation, unified loader with the runtime attach, click tier-merge,
per-frame `pump()` wiring, the navigation drain, and the `--no-script`
flag) added 565,248 exe (9.01%) and 122,426 rlib (2.79%) bytes over the
task-1.8 rows. The exe jump is the QuickJS engine code finally being
*referenced* by the shell: the engine crate has carried QuickJS since its
creation, but until 1.9a the desktop shell touched no runtime symbol, so the
linker GC'd the whole QuickJS object set from the executable. The rlib delta
(2.79%) is the honest engine code cost of this task; the exe delta is the
runtime's link-in cost, which the product requires permanently (Tier 2 ships
JS) — on the OS shell target the code is present regardless, and the 1.9a
win is that script-less pages and `--no-script` skip the runtime
*allocation* (RAM), not the code size.
Task 1.9b (the script execution path: the document-side script state machine
and its two FIFOs, the merged inline/external boot pass, the dynamic-script
request and execution drains in `pump()`, the shell's discover -> deliver ->
attach order flip with the shared `Rc<FileResourceLoader>`, and the per-frame
resource delivery) added 14,336 exe (0.21%) and 61,914 rlib (1.37%) bytes over
the task-1.9a rows.
Task 1.10 (the keyboard dispatch entry, the document-side live-input store and
append-only typing defaults, the shell's extracted key/pointer handlers, and
the keyboard regression suites) added 24,576 exe (0.36%) and 78,216 rlib
(1.71%) bytes over the task-1.9b rows. The rlib row is the engine-side cost;
the executable row also includes the shell merge helpers and their tests.
The `.rlib` and `.exe`
are alternative artifacts, not additive sizes: the desktop executable already links the
engine. The three embedded font files total 1,301,256 bytes and are already included in
the executable; see `inoda-desktop/fonts/provenance.json`. These Windows release sizes
do not predict the final embedded binary size.

## Cohort-A performance

### Pipeline totals

| Fixture | Source bytes (measured) | DOM nodes (measured) | Warm total ms (measured) | Executions/sec (measured) | Steady runs / elapsed ms | Glyph estimate bytes (estimate) |
|---|---:|---:|---:|---:|---:|---:|
| A-1 Wikipedia feature phone | 346,287 | 4,313 | 162.45 | 5.42 | 11 / 2,055.42 | 3,674 |
| A-2 Hacker News thread | 6,325 | 266 | 12.38 | 86.12 | 173 / 2,008.81 | 13,724 |
| A-3 lobste.rs thread | 111,615 | 3,833 | 180.31 | 6.08 | 13 / 2,038.55 | 152 |
| A-4 GitHub repository | 317,955 | 3,077 | 75.97 | 13.15 | 27 / 2,053.96 | 228 |
| A-5 Hindi Wikipedia | 317,123 | 3,222 | 319.58 | 3.14 | 7 / 2,135.74 | 4,059 |

`execs_per_sec` is a warm-font full-pipeline rate, not a frame rate or an interaction
latency. Warm total includes file read, font initialization, parse, style, layout, final
shaping, and render. It excludes opt-in memory instrumentation. DOM node counts moved
slightly (+19 A-1, +8 A-2, -4 A-3, +17 A-4, +16 A-5): implied elements and comment /
doctype nodes offset spec text-node concatenation.

### Warm-run stage timings

All values are milliseconds and `measured`. Layout build includes buffer preparation and
intrinsic shaping. Solver includes shaping probes from Taffy measure callbacks. Final
shape is the resolved-width `shape_until_scroll` pass.

| Fixture | Read | Parse | Style | Layout build | Solver | Final shape | Render | Font init |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| A-1 | 0.53 | 32.62 | 28.88 | 74.62 | 15.49 | 5.74 | 4.82 | 1.65 |
| A-2 | 0.37 | 2.14 | 0.27 | 2.31 | 0.47 | 0.14 | 4.78 | 1.69 |
| A-3 | 0.38 | 16.58 | 4.00 | 113.59 | 16.23 | 7.34 | 5.13 | 1.59 |
| A-4 | 0.53 | 23.24 | 4.38 | 32.77 | 7.56 | 3.00 | 1.66 | 1.62 |
| A-5 | 0.90 | 22.03 | 32.61 | 238.85 | 13.00 | 3.46 | 4.67 | 1.82 |

Parse time regressed on every fixture relative to the pre-swap baseline (A-1
25.01 -> 32.62 ms, A-2 1.27 -> 2.14 ms, A-3 12.54 -> 16.58 ms, A-4 16.05 -> 23.24 ms,
A-5 13.42 -> 22.03 ms). The plan anticipates the parse regression: the spec tree builder
allocates more than the minimal builder and buffers input through tendril. The
regression is recorded here, not gated; parser CPU only matters on-target (the Lexbor
swap note in `plans/alternatives-research.md` covers that path). A-5 remains the
slowest full-pipeline case in this baseline (3.14 executions/sec), and its
238.85 ms layout-build stage is the dominant layout cost. This identifies a measurement
lead; it is not permission to bypass the implementation-plan spine for an optimization.
The inertness guard itself improved every stage downstream of parsing: script/style/
noscript raw text no longer shapes into render buffers (glyph estimates dropped from
22,717 to 3,674 on A-1 and 25,791 to 4,059 on A-5; A-2 is unchanged because it has no
inline script/style text, which is also why its golden stayed pixel-identical), layout
build no longer wraps huge script text into lines (A-4's build stage fell from
100.77 to 32.77 ms), and the full-pipeline rate rose on every fixture.

## Cohort-A memory

DOM and Taffy columns are portable `estimate` values. Glyph cache is also an `estimate`:
unique key/image records plus raster payload, excluding allocator and hash capacity. RSS
and peak RSS are `measured` Windows `PROCESS_MEMORY_COUNTERS` values sampled after draw
while the DOM, text buffers, and backend were alive.

| Fixture | DOM estimate bytes | Taffy estimate bytes | Glyph estimate bytes | JS heap bytes | RSS bytes (measured) | Peak RSS bytes (measured) | Peak MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| A-1 | 6,327,075 | 5,264,944 | 3,674 | 0 | 39,014,400 | 39,018,496 | 37.213 |
| A-2 | 385,343 | 324,304 | 13,724 | 0 | 10,358,784 | 10,362,880 | 9.884 |
| A-3 | 3,150,070 | 4,738,640 | 152 | 0 | 39,112,704 | 39,116,800 | 37.305 |
| A-4 | 3,561,487 | 3,617,448 | 228 | 0 | 21,725,184 | 22,200,320 | 21.172 |
| A-5 | 3,439,549 | 3,928,536 | 4,059 | 0 | 38,449,152 | 38,453,248 | 36.672 |

The highest measured peak is A-3 at 39,116,800 bytes (37.305 MiB), close to the
pre-swap baseline's highest peak (A-3 at 37.160 MiB): the inertness guard removed the
script/style raw text that had briefly pushed A-1 to a 43.000 MiB peak in the
task-1.1 measurement. This is a desktop baseline only.
Estimates must not be added to RSS or presented as an allocator-exact breakdown.
JavaScript heap is zero because this pipeline does not instantiate a runtime
(`js_runtime_present: false`), not because script memory was measured and found
negligible.

DOM-estimate exclusions include selector/atom internals and allocator overhead.
Taffy-estimate exclusions include private SlotMap spare capacity, grid/detail allocations,
and allocator overhead. The exact formulas are linked to
`Document::estimate_memory_bytes()` and `layout::estimate_taffy_bytes()` in
`inoda-core/ARCHITECTURE.md`.

## Reproduce

Build first, then run each command against the same commit and host profile:

```powershell
cargo build --release --manifest-path inoda-desktop/Cargo.toml --config profile.release.debug=0

$shell = "inoda-desktop/target/release/inoda-desktop.exe"
$fixtures = Get-ChildItem -LiteralPath "fixtures/a" -Directory -Filter "A-*" | Sort-Object Name
foreach ($fixture in $fixtures) {
    & $shell --perf (Join-Path $fixture.FullName "index.html")
    & $shell --mem (Join-Path $fixture.FullName "index.html")
}
Get-Item -LiteralPath "inoda-desktop/target/release/inoda-desktop.exe"
Get-ChildItem -Path "inoda-desktop/target/release/deps" -Filter "libinoda_core-*.rlib" | Select-Object FullName,Length
```

Stale `libinoda_core-*.rlib` files from earlier builds may remain in `deps`; the
recorded rlib is the one produced by the recorded build of the source state above.
Do not compare these numbers with debug runs or with a different host without recording a
new provenance row. Deliberate changes to instrumentation formulas must be recorded as a
new baseline rather than silently rewriting this one.
