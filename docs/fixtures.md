# Fixtures — the offline corpus

The measurement loop (AGENTS.md §8, `MEASUREMENT_PROTOCOL.md`) runs against saved
real-world pages, not live network fetches and not synthetic HTML. This document
defines how fixtures are acquired, named, and refreshed.

## Cohorts

| Cohort | Technology focus | Seeded by plan task 0.2 |
|---|---|---|
| A | text-flow / articles / documentation | 5 pages |
| B | search / login / forms | 3 pages |
| C | JS-driven apps / chat / feeds | 3 pages |

Cohort membership is by **technology the page exercises**, not by site. Draw pages from
top-visited sites in the target market (top-N India on 2G/3G, Tranco/CrUX-ranked), not
arbitrary pages. The initial seed set (the "Core-5"): Wikipedia mobile, Hacker News,
DDG lite, old Reddit, GitHub mobile.

## Layout and naming

```
fixtures/
  a/                                  # cohort a
    A-1-wikipedia-mobile-feature-phone/
      index.html                      # entry point, references rewritten to relative paths
      assets/                         # captured subresources (css, img, svg, ...)
      provenance.json                 # acquisition metadata (see below)
  b/
  c/
  malformed/                          # plan task 1.3: deliberately broken HTML
```

Fixture names: `<cohort-number>-<site>-<slug>`, all lowercase, hyphen-separated.
The cohort prefix on the directory name is redundant with the parent directory but
keeps individual files self-describing in tool output.

## Acquisition

**Canonical method — SingleFile extension.** Capture the page with the SingleFile
browser extension (one self-contained HTML file, subresources inlined as data URIs),
then place the file as `index.html` and set `provenance.json`'s `method` to
`"singlefile"`. Use this when the page's JS behavior matters (cohort C): the script
fallback captures only plain `<script src>` references, not bundles that build DOM at
runtime.

**Fallback method — the committed script.** The `wget -p -k` equivalent:

```
powershell -File tools\fetch-fixture.ps1 -Url <url> -Name <name> -Cohort a
```

`tools/fetch-fixture.ps1` fetches the page plus one level of subresources (stylesheets,
images, plain scripts), rewrites references to relative `assets/...` paths, follows
`url(...)`/`@import` inside captured CSS one extra level, decodes HTML entities in
extracted URLs, retries transient connection failures (3 attempts), and writes
`provenance.json`. It does not execute page JavaScript, so lazy-loaded or
runtime-injected resources are absent by construction; prefer SingleFile for
JS-heavy pages.

## Provenance

Every fixture directory carries `provenance.json`:

- `url` — the live source
- `captured` — UTC capture timestamp
- `method` — `"singlefile"` or `"fetch-fixture.ps1"`
- `cohort` — a/b/c/malformed
- `index_sha256` — hash of the captured HTML at acquisition time
- `files[]` — every subresource: source URL, local path, SHA-256

Provenance is what makes a fixture auditable: anyone can re-derive what was captured,
when, from where, and verify none of the bytes changed since.

## Refresh rule

The corpus is a living document, not a frozen snapshot. **Refresh is triggered, not
just scheduled:** when a fixture's live site changes its stack enough that the fixture
no longer matches what a user would see (layout engine rewrite, framework swap,
redesign), re-capture the fixture and update its provenance. A fixture that no longer
resembles its live source produces measurements against a page nobody visits.

## Current corpus

| Fixture | Cohort | Source | Captured |
|---|---|---|---|
| A-1-wikipedia-mobile-feature-phone | a | en.m.wikipedia.org/wiki/Feature_phone | 2026-11-14 |

Task 0.2 seeds the remaining Cohort A/B/C pages; this table grows with the corpus.
