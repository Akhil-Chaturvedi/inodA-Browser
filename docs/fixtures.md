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
keeps individual files self-describing in tool output. Malformed fixtures (plan
task 1.3) use `M-<NN>-<slug>` directories with `index.html` plus `provenance.json`;
they are hand-authored, not captured, so the acquisition rules below do not apply
to them.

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
- `index_sha256` — hash of the final rewritten `index.html`
- `files[]` — every subresource: source URL, local path, SHA-256
- `notes` — optional capture limitations; cohort-C script captures record that
  runtime-JavaScript-built DOM is absent by construction

Provenance is what makes a fixture auditable: anyone can re-derive what was captured,
when, from where, and verify none of the bytes changed since. The acquisition script
allows only public HTTP(S) destinations (including redirects), fails HTTP error
statuses, caps each response and the aggregate capture, retries transient failures
three times, and hashes rewritten bytes. Missing subresources are warnings rather than
a reason to discard the page capture.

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
| A-2-hacker-news-item-thread | a | news.ycombinator.com/item?id=1 | 2026-11-21 |
| A-3-lobsters-thread | a | lobste.rs/s/cmifpg/levent_alpoge_claims_proof_riemann | 2026-11-22 |
| A-4-github-repo-page | a | github.com/rust-lang/rust | 2026-11-22 |
| A-5-hi-wikipedia-devanagari | a | hi.m.wikipedia.org/wiki/मोबाइल_फ़ोन | 2026-11-22 |
| B-1-ddg-lite-results | b | lite.duckduckgo.com/lite/?q=rust+programming | 2026-11-22 |
| B-2-github-login | b | github.com/login | 2026-11-22 |
| B-3-wikipedia-userlogin | b | en.m.wikipedia.org/wiki/Special:UserLogin | 2026-11-22 |
| C-1-hacker-news-front | c | news.ycombinator.com/ | 2026-11-22 |
| C-2-lobsters-front | c | lobste.rs/ | 2026-11-22 |
| C-3-github-front | c | github.com/ | 2026-11-22 |

The planned old.reddit.com thread and front page could not be captured: old Reddit now
redirects anonymous requests to a login page. lobste.rs is the recorded substitute for
both slots because its server-rendered thread and feed pages exercise the same static
HTML/text-flow technology. Revisit the substitution only if anonymous old-Reddit access
returns. Cohort-C captures are static snapshots; runtime-JavaScript-built DOM is absent
by construction, with an owner SingleFile recapture optional after plan task 1.9b.

## Script-behavior corpus

`fixtures/scripts/` holds hand-authored, task-scoped fixtures (not corpus captures, so
they are not part of any cohort and never enter the measurement protocol). They pin the
script execution paths that a live corpus page cannot pin deterministically:

| Fixture | Behavior |
|---|---|
| S-01-external-script-mutation | a classic external script mutates the DOM during the boot pass, proving the discover -> deliver -> attach order end to end |
| S-02-dynamic-script-mutation | an inline script inserts a `script[src]` whose file mutates the DOM, proving the pump -> deliver -> pump path in the interactive loop |

Provenance follows the schema above with `"method": "hand-authored"` and a `cohort` of
`"scripts"`. Extend this corpus only with new script-behavior fixtures plus their tests.

## Malformed corpus

`fixtures/malformed/` holds 10 hand-authored, spec-derived adversarial fixtures
(plan task 1.3). Each targets one tree-construction or tokenizer behavior with a
spec-plausible outcome: implied end tags for `p`/`li`, table foster parenting, the
adoption agency for misnested formatting, stray `</td>`/`</tr>`, nested forms, a
raw-text `</scripty>` trap, `--!>` comment ends plus an unterminated comment, a
legacy public/system doctype followed by a bogus doctype, attribute forms
(lowercased names, unquoted values, boolean attributes, first-wins duplicates,
entity decoding), and NUL/C0 control references.

Provenance follows the schema above with `"method": "hand-authored"`, an empty
`files[]`, and a `spec` field naming the WHATWG section the fixture derives from.

Every fixture carries an engine unit test (`html::sink::malformed_corpus`)
asserting its spec-plausible tree outcome and a panic-free `--dump-dom` pass,
and each file seeds the `fuzz_parse_html` corpus (`inoda-core/fuzz/corpus/
fuzz_parse_html/mNN-<slug>.html`). Extend this corpus only with new
spec-derived cases plus their tests; never edit a fixture to make a result
improve.

| Fixture | Behavior | Spec section |
|---|---|---|
| M-01-implied-p-li | implied `</li>`/`</p>` | parsing-main-inbody |
| M-02-foster-parenting | foster parenting before `<table>` | appropriate-place-for-inserting-a-node |
| M-03-adoption-agency | misnested formatting reparenting | adoption-agency-algorithm |
| M-04-stray-table-ends | stray `</td></tr>` ignored | parsing-main-intable |
| M-05-nested-forms | nested `<form>` start tag ignored | parsing-main-inbody (form element pointer) |
| M-06-script-rawtext-trap | `</scripty>` does not end script data | script-data-state |
| M-07-comment-end-bang | `--!>` comment end; EOF in comment | comment-end-bang-state |
| M-08-legacy-bogus-doctypes | legacy doctype stored; later DOCTYPE ignored | the-initial-insertion-mode |
| M-09-attribute-forms | lowercase names, unquoted/boolean values, first-wins duplicates, entities | attribute-name-state |
| M-10-nul-controls | NUL reference to U+FFFD; control reference emitted | numeric-character-reference-end-state |

Task 0.2 verified all eleven fixtures with `inoda-desktop --screenshot`; every pipeline
run completed without a panic. Task 0.14 adds `tools/check-cohort-a.ps1` and the committed
regression limits in `tools/cohort-a-baseline.json`; the script reports current layout gaps
without treating them as correct rendering. This table grows with the corpus.
