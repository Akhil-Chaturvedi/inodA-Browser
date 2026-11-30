# Budget baseline

Phase-0 baseline for plan task 0.15. These are host measurements, not claims about
unmeasured on-target performance or memory use.

## Provenance

- **Source commit:** `5f21a3d7be9c8642277e6bab1d411c7625546932` (post-review refresh).
- **Measurement date:** 2026-11-30, local time.
- **Host:** Microsoft Windows 10 Pro.
- **Toolchain:** `rustc 1.93.1 (01f6ddf75 2026-02-11)`.
- **Build:** `cargo build --release --manifest-path inoda-desktop/Cargo.toml --config profile.release.debug=0`.
- **Method:** one warm `--perf` run and a separate `--mem` process per fixture. Performance
  runs were sequential. Each execution-rate loop ran for two seconds after the warm run,
  with complete fresh-DOM parse/style/layout/draw iterations and only the bundled font
  database shared. Memory collection is opt-in for `--mem` and is excluded from `--perf`.
  Tables round timings to 0.01 ms and rates to 0.01; byte sizes and counters are exact.

This refresh supersedes the earlier task-0.17 baseline after viewport glyph culling,
opt-in memory instrumentation, and the corrected Taffy cache estimate. The prior
measurements remain in Git history, not in this table.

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
| `inoda-desktop/target/release/inoda-desktop.exe` | 5,724,672 | 5.460 | measured file size |
| `inoda-desktop/target/release/deps/libinoda_core-f9a31aabfbbb4284.rlib` | 3,870,122 | 3.691 | measured file size |

The `.rlib` and `.exe` are alternative artifacts, not additive sizes: the desktop
executable already links the engine. The three embedded font files total 1,301,256 bytes
and are already included in the executable; see `inoda-desktop/fonts/provenance.json`.
These Windows release sizes do not predict the final embedded binary size.

## Cohort-A performance

### Pipeline totals

| Fixture | Source bytes (measured) | DOM nodes (measured) | Warm total ms (measured) | Executions/sec (measured) | Steady runs / elapsed ms | Glyph estimate bytes (estimate) |
|---|---:|---:|---:|---:|---:|---:|
| A-1 Wikipedia feature phone | 346,287 | 4,294 | 272.76 | 5.67 | 12 / 2,116.81 | 3,674 |
| A-2 Hacker News thread | 6,325 | 258 | 76.24 | 98.98 | 198 / 2,000.31 | 13,724 |
| A-3 lobste.rs thread | 111,615 | 3,837 | 291.09 | 3.65 | 9 / 2,465.69 | 152 |
| A-4 GitHub repository | 317,955 | 3,060 | 286.17 | 16.44 | 33 / 2,006.91 | 228 |
| A-5 Hindi Wikipedia | 317,123 | 3,206 | 692.89 | 3.12 | 7 / 2,242.20 | 4,059 |

`execs_per_sec` is a warm-font full-pipeline rate, not a frame rate or an interaction
latency. Warm total includes file read, font initialization, parse, style, layout, final
shaping, and render. It excludes opt-in memory instrumentation.

### Warm-run stage timings

All values are milliseconds and `measured`. Layout build includes buffer preparation and
intrinsic shaping. Solver includes shaping probes from Taffy measure callbacks. Final
shape is the resolved-width `shape_until_scroll` pass.

| Fixture | Read | Parse | Style | Layout build | Solver | Final shape | Render | Font init |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| A-1 | 116.42 | 25.01 | 25.84 | 80.51 | 12.38 | 4.81 | 4.82 | 2.72 |
| A-2 | 59.75 | 1.27 | 0.26 | 2.34 | 0.63 | 0.14 | 8.99 | 2.84 |
| A-3 | 104.37 | 12.54 | 4.41 | 133.96 | 22.62 | 6.99 | 4.13 | 2.02 |
| A-4 | 212.36 | 16.05 | 6.29 | 36.64 | 5.91 | 2.48 | 4.68 | 1.72 |
| A-5 | 402.72 | 13.42 | 24.71 | 228.40 | 12.34 | 4.65 | 4.56 | 1.90 |

A-5 is the slowest full-pipeline case in this baseline (3.12 executions/sec), and its
228.40 ms layout-build stage is the dominant layout cost. This identifies a measurement
lead; it is not permission to bypass the implementation-plan spine for an optimization.

## Cohort-A memory

DOM and Taffy columns are portable `estimate` values. Glyph cache is also an `estimate`:
unique key/image records plus raster payload, excluding allocator and hash capacity. RSS
and peak RSS are `measured` Windows `PROCESS_MEMORY_COUNTERS` values sampled after draw
while the DOM, text buffers, and backend were alive.

| Fixture | DOM estimate bytes | Taffy estimate bytes | Glyph estimate bytes | JS heap bytes | RSS bytes (measured) | Peak RSS bytes (measured) | Peak MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| A-1 | 6,225,989 | 5,287,136 | 3,674 | 0 | 38,096,896 | 38,100,992 | 36.336 |
| A-2 | 368,652 | 315,840 | 13,724 | 0 | 10,076,160 | 10,080,256 | 9.613 |
| A-3 | 3,003,110 | 4,748,520 | 152 | 0 | 38,961,152 | 38,965,248 | 37.160 |
| A-4 | 3,320,835 | 3,736,080 | 228 | 0 | 21,700,608 | 21,852,160 | 20.840 |
| A-5 | 3,282,197 | 3,947,296 | 4,059 | 0 | 38,240,256 | 38,244,352 | 36.473 |

The highest measured peak is A-3 at 38,965,248 bytes (37.160 MiB). This is a desktop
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
Get-ChildItem -Path "inoda-desktop/target/release/deps" -Filter "libinoda_core-*.rlib" | Select-Object FullName,Length
```

Do not compare these numbers with debug runs or with a different host without recording a
new provenance row. Deliberate changes to instrumentation formulas must be recorded as a
new baseline rather than silently rewriting this one.
