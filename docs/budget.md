# Budget baseline

Phase-0 baseline for plan task 0.15. These are host measurements, not claims about
unmeasured on-target performance or memory use.

## Provenance

- **Source commit:** `4776b168a98e51134c06e99df5cff5a5efc05935` (task 0.17).
- **Measurement window:** 2026-11-26 to 2026-11-27, local time.
- **Host:** Microsoft Windows 10 Pro.
- **Toolchain:** `rustc 1.93.1 (01f6ddf75 2026-02-11)`.
- **Build:** `cargo build --release --manifest-path inoda-desktop/Cargo.toml --config profile.release.debug=0`.
- **Method:** one warm `--perf` run and a separate `--mem` process per fixture. Performance
  runs were sequential. Each execution-rate loop ran for two seconds after the warm run,
  with complete fresh-DOM parse/style/layout/draw iterations and only the bundled font
  database shared. Tables round timings to 0.01 ms and rates to 0.01; byte sizes and
  counters are exact.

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
| `inoda-desktop/target/release/inoda-desktop.exe` | 5,715,456 | 5.451 | measured file size |
| `inoda-desktop/target/release/deps/libinoda_core-f9a31aabfbbb4284.rlib` | 3,788,428 | 3.613 | measured file size |

The `.rlib` and `.exe` are alternative artifacts, not additive sizes: the desktop
executable already links the engine. The three embedded font files total 1,301,256 bytes
and are already included in the executable; see `inoda-desktop/fonts/provenance.json`.
These Windows release sizes do not predict the final embedded binary size.

## Cohort-A performance

### Pipeline totals

| Fixture | Source bytes (measured) | DOM nodes (measured) | Warm total ms (measured) | Executions/sec (measured) | Steady runs / elapsed ms | Glyph estimate bytes (estimate) |
|---|---:|---:|---:|---:|---:|---:|
| A-1 Wikipedia feature phone | 346,287 | 4,294 | 304.69 | 5.94 | 12 / 2,021.89 | 68,563 |
| A-2 Hacker News thread | 6,325 | 258 | 40.97 | 87.38 | 175 / 2,002.81 | 22,012 |
| A-3 lobste.rs thread | 111,615 | 3,837 | 216.67 | 6.48 | 13 / 2,007.38 | 56,581 |
| A-4 GitHub repository | 317,955 | 3,060 | 210.89 | 13.30 | 27 / 2,030.72 | 43,004 |
| A-5 Hindi Wikipedia | 317,123 | 3,206 | 494.19 | 2.57 | 6 / 2,338.46 | 218,147 |

`execs_per_sec` is a warm-font full-pipeline rate, not a frame rate or an interaction
latency. Warm total includes file read, font initialization, parse, style, layout, final
shaping, render, and instrumentation overhead.

### Warm-run stage timings

All values are milliseconds and `measured`. Layout build includes buffer preparation and
intrinsic shaping. Solver includes shaping probes from Taffy measure callbacks. Final
shape is the resolved-width `shape_until_scroll` pass.

| Fixture | Read | Parse | Style | Layout build | Solver | Final shape | Render | Font init |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| A-1 | 137.36 | 20.32 | 27.13 | 70.74 | 12.28 | 4.70 | 29.17 | 2.79 |
| A-2 | 26.85 | 1.23 | 0.26 | 2.34 | 0.53 | 0.15 | 8.02 | 1.58 |
| A-3 | 73.21 | 8.82 | 3.37 | 83.98 | 13.88 | 7.22 | 24.52 | 1.61 |
| A-4 | 140.86 | 17.05 | 3.63 | 24.34 | 5.80 | 2.11 | 15.36 | 1.67 |
| A-5 | 134.80 | 12.81 | 22.14 | 217.60 | 11.50 | 3.53 | 90.04 | 1.63 |

A-5 is the slowest full-pipeline case in this baseline (2.57 executions/sec), and its
217.60 ms layout-build stage is the dominant layout cost. This identifies a measurement
lead; it is not permission to bypass the implementation-plan spine for an optimization.

## Cohort-A memory

DOM and Taffy columns are portable `estimate` values. Glyph cache is also an `estimate`:
unique key/image records plus raster payload, excluding allocator and hash capacity. RSS
and peak RSS are `measured` Windows `PROCESS_MEMORY_COUNTERS` values sampled after draw
while the DOM, text buffers, and backend were alive.

| Fixture | DOM estimate bytes | Taffy estimate bytes | Glyph estimate bytes | JS heap bytes | RSS bytes (measured) | Peak RSS bytes (measured) | Peak MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| A-1 | 6,225,981 | 6,936,032 | 68,563 | 0 | 37,990,400 | 37,994,496 | 36.234 |
| A-2 | 368,644 | 414,912 | 22,012 | 0 | 10,166,272 | 10,170,368 | 9.699 |
| A-3 | 3,003,102 | 6,221,928 | 56,581 | 0 | 38,866,944 | 38,871,040 | 37.070 |
| A-4 | 3,320,827 | 4,911,120 | 43,004 | 0 | 21,786,624 | 21,876,736 | 20.863 |
| A-5 | 3,282,189 | 5,178,400 | 218,147 | 0 | 38,387,712 | 38,391,808 | 36.613 |

The highest measured peak is A-3 at 38,871,040 bytes (37.070 MiB). This is a desktop
baseline only. Estimates must not be added to RSS or presented as an allocator-exact
breakdown. JavaScript heap is zero because this pipeline does not instantiate a runtime
(`js_runtime_present: false`), not because script memory was measured and found negligible.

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
Get-Item -LiteralPath "inoda-desktop/target/release/deps/libinoda_core-*.rlib"
```

Do not compare these numbers with debug runs or with a different host without recording a
new provenance row. Deliberate changes to instrumentation formulas must be recorded as a
new baseline rather than silently rewriting this one.
