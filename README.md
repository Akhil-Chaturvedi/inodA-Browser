# inodA Browser

An experimental web browser engine for resource-constrained embedded systems. The engine parses a subset of HTML, CSS, and JavaScript with bounded memory usage and CPU overhead. It is not a replacement for Chromium or Firefox; it is a minimal rendering engine for specialized hardware where those browsers cannot run.

## Repository structure

```
inodA-Browser/
  inoda-core/      -- the browser engine library (Rust crate)
  inoda-desktop/   -- the desktop test shell (Rust binary)
  .gitignore
```

### inoda-core

The engine library. It handles:

- HTML parsing (html5ever 0.40 WHATWG tree construction, streamed into a generational arena DOM through a TreeSink)
- CSS parsing and style computation (specificity, inheritance, shorthand expansion, cascade)
- Flexbox/Grid layout (via the Taffy crate)
- 2D rendering (via an abstract backend trait implemented by the host)
- JavaScript execution (embedded QuickJS with a subset of the Web API)

See [inoda-core/README.md](inoda-core/README.md) for module details, API surface, build instructions, and the full limitations list.

See [inoda-core/ARCHITECTURE.md](inoda-core/ARCHITECTURE.md) for data flow, data structures, and design decisions.

### inoda-desktop

The desktop test shell. A minifb window at 240x320 logical pixels rendered at 2x scale, with shell-level loading and offline states drawn by an embedded bitmap font. `inoda-desktop <file>` loads a local file through the full engine pipeline (parse, async resource discovery and completion, settle, style, layout, tiny-skia draw) and presents it; `--screenshot <file.html> <out.png>` runs the same pipeline headlessly to a PNG. `--viewport 320x240 <file>` starts in landscape, `--viewport 320x240 --screenshot <file> <out.png>` renders that size headlessly, and interactive resizes retain DOM/font/text caches while rerunning layout at the new logical size through the versioned `HostHal::set_viewport` contract. The default remains 240x320 and the existing golden is unchanged.
 `--dump-dom <file.html>` prints the parsed arena as indented, escaped HTML without opening a window. `--dump-styles <file.html>` runs the cascade and prints per-node resolved styles as JSON. `--dump-layout <file.html>` also runs layout and prints absolute node boxes and shaped text-run geometry with matching node IDs. Since task 1.26 the shell fetches external `<link rel=stylesheet>` CSS, `<script src>`, and `<img src>` over local fixture paths through the engine's asynchronous ResourceLoader (relative URLs only; unresolvable URLs complete as failures) and renders once the stylesheet set settles; the fetched CSS is not applied yet (implementation-plan task 2.11), so pages still render as unstyled flow on white. Since task 1.9a the shell attaches the script runtime to the pipeline when scripting is on and the document contains `<script>` elements, so script mutations flow through the standard dirty re-render; script-less pages never allocate a runtime, `--no-script` disables scripting everywhere (with `<noscript>` content rendered), and headless commands execute boot scripts but pump no timers and drain no navigation. Since task 1.9b the resource pass runs before the runtime attaches, so external scripts execute from their stored bytes in the same document-order boot pass as inline scripts; the interactive loop keeps the loader alive and delivers queued completions once per frame (input -> pump -> deliver -> drain navigation -> draw), so a dynamically inserted script loads and executes while the page lives, while a one-shot capture never pumps it. Since task 1.6 the interactive window maps keyboard events with a shell-side key-mapping table (edge-detected; modifiers composed at event time); runtime-attached pages use `JsEngine::dispatch_keyboard` since task 1.10, while script-less pages keep `InputHal::key`. Left-click press edges route through `InputHal::pointer` (view coordinates; the engine translates by the scroll offset internally), so focus and Tab traversal work engine-side; since task 1.10 a runtime-attached page receives bubbling keydown/keyup events, a minimal append-only text-input model emits input/change, and a prevented keydown suppresses the shell-owned scroll default; since 1.9a a click also dispatches a JS `click` event when a runtime is attached. Since task 1.7 the mouse wheel (40 px per notch), PageUp/PageDown (one viewport), and the Up/Down arrows (40 px) scroll the document through `InputHal::scroll`; scrolling is a view transform re-presented through a draw-only path, and no focus ring paints until tasks 2.4/2.5. Input is dropped while the document is pre-settle, and Esc closes the window before reaching the engine. `--screenshot <file.html> <out.png> [--scroll-y <px>]` captures a scrolled view headlessly (default 0, so committed goldens stay byte-identical).

For deterministic shaping, the shell starts with an empty font database and loads only bundled Noto Sans, Noto Sans Mono, and Noto Sans Devanagari Regular faces under a fixed `en-US` locale; host fonts and locale are not consulted. The fonts are OFL 1.1 licensed, with license texts and SHA-256 acquisition provenance in [`inoda-desktop/fonts/`](inoda-desktop/fonts/provenance.json). [`src/fonts.rs`](inoda-desktop/src/fonts.rs) contains the database constructor and a Devanagari `.notdef` regression test.

`--golden <expected.png> <actual.png>` decodes two PNGs and requires identical dimensions and premultiplied pixels; drift prints a mismatch count and the first differing coordinate and exits non-zero. Committed baselines are `goldens/render-test.png` and `goldens/a2-hacker-news-item-thread.png`. The workflow in `.github/workflows/ci.yml` runs both crates' tests and regenerates/compares both images on Ubuntu and Windows. Update goldens only as a deliberate visual change, never to hide an unexplained regression.

`--perf <file.html>` prints JSON with source/DOM counts, read/parse/resource-discovery/style/layout/final-shaping/draw timings, glyph-cache counters, and `execs_per_sec`. The `resources_ms` stage (task 1.26) covers discovery plus completion delivery over the local fixture files. Layout build includes intrinsic shaping and the solver includes its shaping probes; `shaping_ms` is the final resolved-width pass. The rate is measured over complete fresh-DOM parse/discover/settle/style/layout/draw runs for two seconds with only the bundled font database shared, so it is a warm-font pipeline rate rather than a frame-only rate. `glyph_cache_estimate` counts unique key/image records and raster payload bytes, excluding allocator and hash-capacity overhead.

`--mem <file.html>` prints `dom_est_bytes`, `stored_resource_bytes`, `taffy_est_bytes`, `glyph_cache_bytes`, `js_heap_bytes`, `rss_bytes`, and `peak_rss_bytes`. `stored_resource_bytes` (task 1.26) is its own labeled line counting fetched resource bytes stored on elements — success byte capacity and failure message length — never merged into the DOM estimate or summed into an allocator-exact total. Memory collection is opt-in for this command; normal renders and `--perf` do not run those estimators or OS samples. DOM/Taffy values are portable estimates with documented exclusions, not allocator-exact totals. Current and peak working-set sizes come from two small `windows-sys` APIs on Windows and are `null` on other hosts. Since task 1.9a `js_runtime_present` reports truthfully whether the runtime attached for the load (scripting on and the document contains scripts); `js_heap_bytes` stays zero until a QuickJS heap API is wired rather than inventing a measurement.

## Current state

HTML is parsed with html5ever's WHATWG tree-construction algorithm (the spec algorithm major browsers use: implied elements, foster parenting, adoption agency, `<li>`/`<p>` scoping) and built directly into an intrusive linked-list arena DOM (`generational_arena`) through a `TreeSink`. Each node stores parent, child, and sibling pointers directly for O(1) traversal and mutation. Tag names for standard HTML elements are interned as `DefaultAtom`; custom element names use a heap-allocated `String` variant (`LocalName`) to avoid exhausting the global intern pool.

CSS selectors are pre-parsed into ASTs and distributed into hash-map buckets keyed by tag (`DefaultAtom`), class (`String`), and ID (`String`) for sublinear lookup. Class and ID bucket keys are not interned because they are uncontrolled user input; frameworks like Tailwind and CSS-in-JS generate thousands of randomized class names per session, and interning them as `DefaultAtom` would grow the global pool permanently. Property names in parsed `Declaration` objects use a typed `PropertyName` enum covering all supported properties, making cascade property matching an integer comparison rather than a string deref. Layout-critical keywords (e.g. `display: flex`) resolve to local enums (`DisplayKeyword`, `FlexDirectionKeyword`, etc.) during the cascade to eliminate per-frame string matching in the layout engine. Combinators (`>`, space, `+`, `~`) are evaluated by walking arena parent and sibling pointers. Attribute selectors (`[attr]`, `[attr=value]`) are matched against `ElementData::attributes`. Property values are parsed into typed `StyleValue` enums during cascade.

`ElementData::classes` stores class tokens in a single space-separated `String` rather than a `Vec`. The CSS cascade uses `split_whitespace()` iteration to check matches on-the-fly, and arrays rule buckets into a `SmallVec<[&[IndexedRule]; 8]>` to avoid per-element heap allocations during the cascade loops while skipping explicit lifetime gymnastics. ID values and attribute keys are also stored as `String` because they are uncontrolled user inputs; interning them as `DefaultAtom` would cause the global intern pool to grow permanently. For security, limits are enforced: `MAX_ATTRIBUTES = 32` per element, `MAX_ATTRIBUTE_VALUE_LEN = 16KB` per value. Timer creation is limited to `MAX_TIMERS = 256` concurrent active timers. This prevents both heap fragmentation and memory exhaustion attacks from uncontrolled input.

`ComputedStyle` is stored directly in `ElementData`, populated once by `css::compute_styles()`. `TextData` uses a lightweight `TextComputedStyle` struct containing only `font_size` and `color`, since text nodes do not have box layout properties. Layout and rendering read from these fields directly, frame-to-frame, without building any intermediate style tree. `document.stylesheet` is persistent and merged in-place as `<style>` tags are encountered during parsing. Font-size values expressed as `em` are resolved during the style cascade using the parent element's resolved pixel size. `rem` is resolved against `Document.root_font_size`, which defaults to 16px and is configurable by the host.

Text measurement uses `cosmic-text` for HarfBuzz-based shaping. Text is shaped once in a pre-pass to calculate intrinsic metrics. Taffy's layout solver invokes `buffer.set_size()` during the measure pass to re-paginate text at available widths; `TextMeasureContext` caches the last definite width and line count so repeated measure probes at the same width skip redundant work. After convergence, `finalize_text_measurements` performs final shaping at resolved dimensions. Buffer cache for nodes removed from the DOM is evicted at the start of each layout call.

The JS engine is single-threaded via `Rc<RefCell<Document>>`. Each DOM node carries a `js_handles` reference counter. JavaScript object identity (`===`) is enforced via a `_wrapNode` WeakRef cache, with traversal methods and `tagName` patched onto the prototype for efficiency. Reference counting prevents double-frees and ensures detached nodes remain in the arena as long as JavaScript holds a handle. Two `FinalizationRegistry` instances pair every `js_handles += 1` from raw DOM getters with a GC callback: `__nodeRegistry` clears the WeakRef map entry for canonical wrappers; `__ephemeralRegistry` decrements only when a duplicate raw wrapper is discarded on a cache hit. `_garbageCollectNodeRaw` maps to `try_cleanup_node` in Rust. Nodes are cleared from the arena by a batched `collect_garbage()` sweep once they are both detached and unreferenced. Construct the engine with `JsEngine::try_new` and handle `JsEngineError` from initialization, `execute_script`, and `dispatch_event`; attach it to a loaded document with `JsEngine::attach` (tasks 1.9a and 1.9b), which executes the document's inline and external scripts in one document-order boot pass and fires the DOMContentLoaded/load lifecycle; dynamically inserted scripts load through the host `ResourceLoader` and execute when the engine's `pump()` drains their completion queue. Since task 1.10, `JsEngine::dispatch_keyboard` merges the runtime and host input tiers: keydown/keyup bubble through the standard event path, enabled text inputs accept an append-only character/Backspace model with input/change events, and the desktop shell suppresses its scroll default when keydown is prevented. Typed values remain invisible until the form-rendering task and have no JS `value` property yet. The `window` object (task 1.8) is an immutable alias of `globalThis`: window-level listener registries fire at the super-root endpoints of every dispatched event, `location` exposes the host-set URL state (`href`, `hash` with a window-targeted `hashchange`, `reload`/`assign` routed through the host `NavigationHal`), and `innerWidth`/`innerHeight`/`devicePixelRatio` are getter properties over document state. JS DOM mutations set `document.dirty = true`; the host application is responsible for re-running the pipeline. `setTimeout`, `setInterval`, `clearTimeout`, and `clearInterval` are exposed; timers fire only when the host calls `JsEngine::pump()`. Every 60 calls to `pump()`, `document.collect_garbage()` is called to process the handle deletion queue. `pump()` also executes pending microtasks until the job queue is empty.

There is no networking, URL resolution, or iframe handling. Subresource loading is asynchronous and host-owned (implementation-plan task 1.26): after parsing, the engine discovers `link[rel=stylesheet]`/`script[src]`/`img[src]` subresources and the host's `ResourceLoader` fetches them off the discovery call, completing each request through `Document::resource_ready` with an engine-issued `ResourceId`; fetched bytes are stored per element and rendering waits for the stylesheet set to settle (failed stylesheets settle fail-open). Fetched CSS is not applied to the cascade yet (task 2.11), external scripts execute from their stored bytes in the boot pass and in the dynamic-script path (task 1.9b) while inline scripts execute through `JsEngine::attach` (task 1.9a), and `<img>` elements still have layout support only (intrinsic sizing via `width`/`height` attributes and `aspect_ratio`); decoding and rasterization remain the host's responsibility via the `RendererBackend` trait. The host application must provide a window, event loop, and graphics backend.

## Building

Requires Rust 1.85 or later.

```
cd inoda-core
cargo build
cargo test
```

Optional Criterion benchmarks (writes HTML reports under `target/criterion/`):

```
cargo bench
cargo bench --bench cascade
```

The desktop shell builds separately:

```
cd inoda-desktop
cargo build
cargo run
```

Parser fuzzing lives in `inoda-core/fuzz/` with `fuzz_parse_html` and `fuzz_parse_css` over the existing parsers. Their initial corpora are unchanged HN/DDG fixture HTML and CSS. On Linux with nightly Rust, run `cargo install cargo-fuzz --version 0.13.2 --locked`, then, from `inoda-core/`, `cargo fuzz run fuzz_parse_html -- -max_total_time=60` or `cargo fuzz run fuzz_parse_css -- -max_total_time=60`. `.github/workflows/fuzz.yml` performs both 60-second smoke runs on Ubuntu nightly; libFuzzer execution is not part of the Windows development test path.

After building the desktop shell, `powershell -File tools/check-cohort-a.ps1` runs the screenshot, DOM/style dump, and layout checks for every cohort-A fixture. It fails on panics, invalid JSON/geometry, non-positive root height, or text overlap/horizontal overflow beyond `tools/cohort-a-baseline.json`. Current gaps are printed even when they are at baseline and the run passes. Use `-UpdateBaseline` only for an intentional layout change; the layout-check stage is separate so task 2.17 can add property-coverage checks without changing process handling.

The Phase-0 release baseline is recorded in [`docs/budget.md`](docs/budget.md): engine/desktop artifact sizes, all five cohort-A `--perf` and `--mem` runs, host provenance, and explicit measured-versus-estimated labels. It is a desktop reference, not evidence of on-target fit.

## License

See repository root for license information.
