# Budget baseline

Phase-0 baseline for plan task 0.15, refreshed for the task-1.1 parser swap.
These are host measurements, not claims about unmeasured on-target performance
or memory use.

## Provenance

- **Source state:** task-1.2 working tree (html5ever 0.40.1 parser swap with the
  html5gum builder removed; parent commit `94673a2`). The binary-size section is
  measured at this state. The performance and memory tables were measured at the
  task-1.1 tree, whose parse pipeline is unchanged by task 1.2 (only unused retired
  builder code was removed).
- **Measurement date:** 2026-11-30, local time.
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
| Usable RAM | about 105 MB | estimate: owner-supplied target allowance, not measured here |
| Logical viewport | 240 x 320 | measured: desktop constants and layout calls |
| Input | T9 keypad, no touch | estimate: product envelope; desktop input is not the target input |

No target board measurement exists yet. Desktop RSS below the usable-RAM estimate does
not establish on-target fit, and no numeric binary-size ceiling is set by Phase 0.

## Binary size

| Artifact | Bytes | MiB | Provenance |
|---|---:|---:|---|
| `inoda-desktop/target/release/inoda-desktop.exe` | 6,215,168 | 5.927 | measured file size |
| `inoda-desktop/target/release/deps/libinoda_core-3d538c5596b1a057.rlib` | 4,016,128 | 3.830 | measured file size |

Compared with the previous baseline, the executable grew by 490,496 bytes (8.6%) and the
engine rlib by 146,006 bytes (3.8%): html5ever/markup5ever/tendril/web_atoms replaced
html5gum, and `string_cache` 0.11 / `phf` 0.14 replaced 0.9/0.11. Removing the retired
html5gum builder in task 1.2 trimmed the rlib by 1,164 bytes from the task-1.1
measurement; the executable is byte-for-byte the same size. The `.rlib` and `.exe`
are alternative artifacts, not additive sizes: the desktop executable already links the
engine. The three embedded font files total 1,301,256 bytes and are already included in
the executable; see `inoda-desktop/fonts/provenance.json`. These Windows release sizes
do not predict the final embedded binary size.

## Cohort-A performance

### Pipeline totals

| Fixture | Source bytes (measured) | DOM nodes (measured) | Warm total ms (measured) | Executions/sec (measured) | Steady runs / elapsed ms | Glyph estimate bytes (estimate) |
|---|---:|---:|---:|---:|---:|---:|
| A-1 Wikipedia feature phone | 346,287 | 4,313 | 252.61 | 4.29 | 9 / 2,095.60 | 22,717 |
| A-2 Hacker News thread | 6,325 | 266 | 15.30 | 80.49 | 161 / 2,000.32 | 13,724 |
| A-3 lobste.rs thread | 111,615 | 3,833 | 184.08 | 5.63 | 12 / 2,130.24 | 152 |
| A-4 GitHub repository | 317,955 | 3,077 | 162.35 | 6.36 | 13 / 2,042.71 | 10,734 |
| A-5 Hindi Wikipedia | 317,123 | 3,222 | 394.65 | 2.57 | 6 / 2,338.12 | 25,791 |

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
| A-1 | 0.74 | 33.48 | 34.17 | 148.97 | 16.87 | 5.89 | 14.49 | 1.96 |
| A-2 | 0.40 | 2.17 | 0.32 | 2.95 | 0.59 | 0.17 | 6.80 | 1.86 |
| A-3 | 0.42 | 17.67 | 4.00 | 125.26 | 16.62 | 7.43 | 4.20 | 1.74 |
| A-4 | 0.55 | 24.79 | 10.77 | 100.77 | 15.34 | 2.26 | 8.85 | 1.73 |
| A-5 | 0.81 | 24.19 | 29.19 | 303.41 | 15.53 | 4.22 | 14.28 | 1.61 |

Parse time regressed on every fixture relative to the previous baseline (A-1
25.01 -> 33.48 ms, A-2 1.27 -> 2.17 ms, A-3 12.54 -> 17.67 ms, A-4 16.05 -> 24.79 ms,
A-5 13.42 -> 24.19 ms), and style time rose with the larger cascaded trees (A-1
25.84 -> 34.17 ms). The plan anticipates the parse regression: the spec tree builder
allocates more than the minimal builder and buffers input through tendril. The
regression is recorded here, not gated; parser CPU only matters on-target (the Lexbor
swap note in `plans/alternatives-research.md` covers that path). A-5 remains the
slowest full-pipeline case in this baseline (2.57 executions/sec), and its
303.41 ms layout-build stage is the dominant layout cost. This identifies a measurement
lead; it is not permission to bypass the implementation-plan spine for an optimization.

## Cohort-A memory

DOM and Taffy columns are portable `estimate` values. Glyph cache is also an `estimate`:
unique key/image records plus raster payload, excluding allocator and hash capacity. RSS
and peak RSS are `measured` Windows `PROCESS_MEMORY_COUNTERS` values sampled after draw
while the DOM, text buffers, and backend were alive.

| Fixture | DOM estimate bytes | Taffy estimate bytes | Glyph estimate bytes | JS heap bytes | RSS bytes (measured) | Peak RSS bytes (measured) | Peak MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| A-1 | 6,327,075 | 5,299,744 | 22,717 | 0 | 45,084,672 | 45,088,768 | 43.000 |
| A-2 | 385,343 | 325,504 | 13,724 | 0 | 10,506,240 | 10,510,336 | 10.023 |
| A-3 | 3,150,070 | 4,742,240 | 152 | 0 | 39,493,632 | 39,497,728 | 37.672 |
| A-4 | 3,561,487 | 3,643,848 | 10,734 | 0 | 31,735,808 | 31,739,904 | 30.270 |
| A-5 | 3,439,549 | 3,956,136 | 25,791 | 0 | 44,322,816 | 44,326,912 | 42.273 |

The highest measured peak is A-1 at 45,088,768 bytes (43.000 MiB), up from the previous
37.160 MiB (A-3): spec parsing renders substantially more of A-1 than the retired
builder did (see the cohort-A acceptance re-baseline in the task-1.1 log), so more DOM,
text buffers, and glyphs are alive at draw time. This is a desktop baseline only.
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
