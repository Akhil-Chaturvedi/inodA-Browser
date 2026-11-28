# Measurement protocol

The cohort pass-rate loop measures real saved pages, not feature counts. Programmatic
acceptance checks are the regression floor; the owner's answers steer the next
technology gap. CI does not wait for the owner, and a green automated run is not a claim
that a page feels like a browser.

Fixtures and their acquisition rules are defined in `docs/fixtures.md`. Run measurements
at one recorded commit, against the fixture bytes committed at that commit. Never edit a
fixture to make a result improve.

## Running a measurement

For every fixture named by the `[MEASURE]` task:

1. Build `inoda-core` and `inoda-desktop`; record the commit and any relevant command-line
   options in `measurement.txt`.
2. Run the current programmatic acceptance checks and the available engine instruments.
   The Phase-0 commands are:

   ```text
   inoda-desktop --screenshot <fixture>/index.html out.png
   inoda-desktop <fixture>/index.html
   ```

   For cohort A, also run `powershell -File tools/check-cohort-a.ps1` after building the
   desktop shell. It checks screenshots, DOM/style dumps, root height, text-run overlap,
   horizontal overflow, and panics. Overlap/overflow limits live in
   `tools/cohort-a-baseline.json`; being at a known-gap baseline is a regression-floor
   pass, not a claim of correct layout. Change that file only through a deliberate
   `-UpdateBaseline` run after an intentional layout change.

   `inoda-desktop --perf <fixture>/index.html` reports stage timings, glyph counters,
   and a two-second warm-font full-pipeline execution rate. Record the JSON numbers
   under automatable facts rather than hand-estimating responsiveness.

   `inoda-desktop --mem <fixture>/index.html` reports portable DOM/Taffy estimates,
   glyph-cache bytes, zero JS heap while no runtime exists, and current/peak working
   set on Windows (`null` elsewhere). Record estimates and RSS as separate quantities;
   do not add them into a fictitious allocator-exact total.

   Add other acceptance commands as those instruments land.
3. Record automatable facts from tool output: DOM/text-node counts, layout dimensions,
   overflow and overlap checks, missing resources, script/image limitations, timing,
   memory, and panics. Do not convert an expected future capability into a pass.
4. The owner opens the interactive window and answers READ, SCROLL, RESPOND, BREAK, and
   FEEL from what is actually visible and operable. A screenshot alone cannot answer
   SCROLL, RESPOND, or RESUME.
5. When session restore is implemented, the owner performs the RESUME procedure: open at
   least two tabs, change scroll and form state, force-kill the process without a clean
   exit, relaunch, and inspect state before first paint. Before then, record
   `not-run (session restore is plan 6.18)`, not `yes`. Task 0.20 supplies only the
   session data model and in-memory storage contract; it does not change this status.
6. Commit one `measurement.txt` inside each measured fixture directory. Preserve earlier
   measurements as history in Git; do not silently rewrite a result to match current code.

A crash, panic, or inability to complete the pipeline is a result, not a reason to omit
the fixture. Capture stderr and mark the affected answers `not-run` with the reason.

## The six questions

### READ - is the text readable and in reading order?

Check that the main content is present, text is not clipped or overlapping, wrapping and
reading order are sensible, required scripts/fonts do not become tofu, and head/metadata
is not presented as article text. Answer `yes` or `no`, followed by concrete observations.

### SCROLL - can you reach the content?

Check that the full document is reachable, scrolling responds to host input, the viewport
moves in the expected direction, and clamping avoids losing content. Answer `yes`, `no`,
or `not-run`, with the input method and the first unreachable region. If scrolling is not
implemented, say so and name the plan task rather than treating it as a defect fixed by
the measurement.

### RESPOND - do clicks and keys do anything?

Exercise the page's links, form controls, buttons, and expected keyboard navigation.
Record what was tried and whether each action produced the expected response. Answer
`yes`, `no`, or `not-run`; distinguish absent engine input from a broken implemented
interaction.

### BREAK - what visibly broke?

List observable failures, including missing CSS or images, malformed layout, overflow,
overlap, unreadable text, wrong colors, nonfunctional controls, errors, and panics.
Separate capture limitations recorded in `provenance.json` from engine failures. `none`
is valid only when the owner observed no breakage.

### FEEL - what is the dominant technology gap?

Choose exactly one **primary** tag from this controlled vocabulary:

| Tag | Meaning |
|---|---|
| `scrolling` | Scrolling, reaching content, or nested-scroll behavior is the dominant gap. |
| `text-flow` | Wrapping, inline layout, fonts, whitespace, or reading order is the dominant gap. |
| `images` | Missing, undecoded, misplaced, or excessively costly images dominate. |
| `css-broken` | Missing or incorrectly applied CSS makes the page substantially wrong. |
| `js-dead` | Required JavaScript behavior is absent or fails. |
| `forms` | Controls, editing, validation, or submission dominate the failure. |
| `navigation` | Links, history, URL handling, or page-to-page navigation dominate. |
| `perf` | The page functions but is too slow or memory-constrained to use. |
| `crash` | A panic, abort, hang, or unrecoverable failure prevents measurement. |
| `other` | None of the above describes the dominant gap; explain it in words. |

Optional secondary tags may record other observed gaps. More specific observations such
as `scroll-stuck` belong in the prose, not in the controlled primary-tag counts.

### RESUME - after force-kill, did the app return to the same place?

Answer `yes` only if the relaunched app restores the same tabs, active tab, scroll
positions, form contents, and media position before first paint after an unclean exit.
Otherwise answer `no` or `not-run`, and list exactly which state survived. A clean
application exit is not the RESUME test.

## `measurement.txt` format

Use the following structure. The metadata, automatable-facts section, six question
headings, and phase-closing question are required; bullet contents vary by fixture. This
codifies the first A-1 measurement and adds RESUME. Keep commands copyable and paths
relative to the repository root.

```text
# measurement.txt - Fixture <id> (<measurement task or reason>)

fixture:  fixtures/<cohort>/<fixture-directory> (<source URL>, captured <date>)
shell:    inoda-desktop @ <branch> <commit> (<pipeline/options/viewport>)
reproduce:
  inoda-desktop --screenshot <fixture>/index.html out.png
  inoda-desktop <fixture>/index.html   (interactive window, Esc closes)

## Automatable facts (engine-instrumented, this run)

- DOM: <element and text-node counts, or not-run with reason>
- Layout root: <width x height and viewport comparison>
- Acceptance: <overlap, scroll-height, overflow, and panic results>
- Resources/scripts/images: <observed availability and known unbuilt stages>
- Performance/memory: <measurements when the instruments exist>
- Panics: <none, or the exact failure and phase>

## READ (human) - is the text readable and in reading order?
Owner: <yes/no and concrete observations>

## SCROLL (human) - can you reach the content?
Owner: <yes/no/not-run, input used, and observations>

## RESPOND (human) - do clicks and keys do anything?
Owner: <yes/no/not-run, actions tried, and observations>

## BREAK (human) - what visibly broke?
Owner + automated draft, merged:
- <specific break or none>

## FEEL (human) - one tag from the vocabulary:
<primary-tag> (primary - <why this dominates>).
Secondary tag observed: <optional controlled tag or observation>.

## RESUME (human) - after force-kill, did the app return to the same place?
Owner: <yes/no/not-run; tabs, active tab, scroll, form, and media state>

## Phase-closing question (owner): does this feel like a browser yet?
<Yes/no, grounded in the measured fixture and the acceptance results.>
```

The final question is answered by the human owner at phase close, anchored to the cohort
results. An agent may transcribe the owner's answer but must not invent one.

## Passes and cohort summaries

Keep automated and human results distinct:

- **Acceptance pass:** all applicable programmatic checks pass and no panic occurs.
- **Human protocol pass:** READ, SCROLL, RESPOND, and RESUME are `yes` for the
  capabilities required at that phase, BREAK contains no unaccepted failure, and the
  owner does not reject the page as unusable. `not-run` is not a pass.
- **Fixture pass:** both of the above pass. A green acceptance run cannot cancel a human
  failure, and a human impression cannot hide an acceptance regression.
- **Cohort pass rate:** `100 * fixture passes / measured fixtures`, reported with the
  numerator and denominator. Also report the acceptance-only and human-only rates so an
  incomplete human run cannot be mistaken for a failure or a pass.

At every `[MEASURE]` phase checkpoint, summarize the committed fixture measurements in
the phase-log entry and measurement commit using this block:

```text
cohort: <a/b/c>
fixture pass: <passed>/<measured> (<percent>%)
acceptance pass: <passed>/<measured> (<percent>%)
human protocol pass: <passed>/<measured> (<percent>%)
primary FEEL tags: <tag=count, tag=count, ...>
next gap: <highest-count tag within the current spine frontier; ties use inventory order>
```

Count each fixture's primary FEEL tag once. The highest count names a technology gap, not
permission to skip hard prerequisites in the implementation plan's spine. One improved
page does not count as cohort progress.
