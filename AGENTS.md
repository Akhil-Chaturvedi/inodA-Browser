# AGENTS.md — How to Work on inodA Browser

This file is the complete onboarding for any agent (or human) with no memory of prior sessions. Read it fully before touching code.

---

## 1. What this project is

**inodA** is a web browser engine written in Rust for resource-constrained feature phones. It is a **library** (`inoda-core/`) that turns HTML+CSS+JS into draw commands, plus host shells (a desktop test shell, and eventually the custom-OS shell) that provide the screen, input, network, and storage.

**Product definition (locked):** inodA is a **browser** — it loads arbitrary untrusted pages from the open web. It is *not* an HMI panel renderer. Target capability is **Tier 2 — "The Interactive Web"**: chat, logins, forms, news with inline media, light SPAs.

**Hardware envelope:** Unisoc SL8521E class — 128 MB RAM (~105 MB usable), 240×320 display, T9 keypad (no touch).

**Explicitly out of scope (do not build):** DRM/EME, WebRTC, WebGL/WebGPU, Service Workers, IndexedDB, HTTP/3, WebTransport. These are sacrifices per the dependency policy for now(see §5).

**The authoritative plan is [`plans/implementation-plan.md`](plans/implementation-plan.md).** Read it. It contains ~150 PR-sized tasks across 7 phases. Everything below explains *how* to execute it, not *what* to build.

---

## 2. The one rule above all others

> **Do not add features the plan does not list. Do not skip steps the plan requires. If the plan seems wrong, stop and ask the owner before deviating.**

This project has a documented history of well-intentioned agents optimizing the wrong constraint (binary size over web compatibility) and hand-rolling subsystems that had working library solutions. The plan was produced by fourteen rounds of adversarial review against the three reference engines (GAFP/Chrome 77, KaiOS/Gecko 84, Ekioh Flow). Trust it over your instincts. If you genuinely believe the plan is wrong, the answer is a conversation with the owner, not a unilateral rewrite.

---

## 3. How to execute a task (the exact loop)

The plan's tasks are numbered per phase (0.1, 0.2, …, 1.1, 1.2, …). **Work one task at a time. Commit after every task.** Do not batch tasks into one commit.

For each task:

1. **Read the task and its exit check** in `plans/implementation-plan.md`.
2. **Check the §Spine** — do not start a task whose hard prerequisites are unbuilt.
3. **Implement it.** Keep the change minimal and scoped to the task.
4. **Run `cargo test`** (and `cargo check` clean, no warnings). All tests must pass.
5. **Update documentation *surgically*** (see §4) — only the parts that this task changed.
6. **Append to `.brain/phases.yaml`** (see §6) — same PR, blocking.
7. **Commit** with the format in §7.
8. If the task is a **[MEASURE]** task, run the measurement protocol (§8) and commit the `measurement.txt` files.
9. Mark the task `- [x]` in `plans/implementation-plan.md`.

**Planning freeze:** no new review, critique, or planning documents may be created until Task 0.11 has produced its `measurement.txt`. Plan amendments required to execute a current task are exempt. The project's failure mode is substituting planning rounds for verification against real pages; this rule exists to cut that loop off.

Then move to the next task per the plan's loop rule: **highest cohort-failure-tag count within the §Spine frontier; ties → inventory order.**

---

## 4. Documentation rules (consistency without churn)

Documentation must always reflect the current code, but commits must not be cluttered with unrelated rewrites.

- **Update only what this task changed.** If you changed the layout engine, update the layout section of `inoda-core/ARCHITECTURE.md` and the layout paragraph of `inoda-core/README.md`. Do **not** rewrite the whole README.
- **Never leave a file stale.** If your change makes a documented claim false, that claim's sentence must be updated in the same commit. A file that was not touched by your change should not appear in your diff unless it now describes something your change altered.
- **No marketing language, no exaggeration, no emojis.** Write engineering reality: what the code does, what it does not do, and its known limitations. The existing READMEs are the tone reference (e.g., "An experimental web browser engine for resource-constrained embedded systems… It is not a replacement for Chromium or Firefox").
- **Module doc comments** (`//!` at the top of `src/*/mod.rs`) must describe the module's actual current behavior and limitations. Update them when behavior changes.
- If a limitation is intentional, document it as a limitation — do not imply it works.
- **No behavior claims without linked evidence.** No document may claim a subsystem works unless it links the test, fixture, screenshot, or measurement that demonstrates it. A claim without linked evidence is a hypothesis and must be written as one.

---

## 5. The dependency policy (locked)

Judging any new crate or component, in this order:

1. **Resource fit** — RAM/CPU/GPU cost on the target, measured on-target, not vendor claims.
2. **Architectural fit** — must not force `Arc`/`Send`, threads, a second DOM model, or a second layout model onto the engine (the engine is deliberately single-threaded `Rc<RefCell>`).
3. **License** — must permit open-source + commercial dual use.
4. **Maintenance health.**
5. **Maturity.**

**If no existing component fully fits, build it in-house or sacrifice the feature** — but self-build is justified only by *measured* failure of the candidate in a spike, never by preference. Never adopt a whole engine (Servo, WebKit, etc.) — that is permanently off the table.

The researched crate verdicts are in [`plans/alternatives-research.md`](plans/alternatives-research.md). Use them; do not re-research from scratch.

---

## 6. The decision log (`.brain/phases.yaml`) — append, exact format

Every task that changes architecture, fixes a bug, or makes a decision **must** append to `.brain/phases.yaml` in the same commit. Read the file from the bottom to match the current format. The structure is:

```yaml
- phase: <roman-or-number>
  title: "<Phase title matching the commit summary line>"
  status: completed
  summary: "<one-paragraph summary of what this phase/task did>"
  topics:
    - topic: "<short topic name>"
      type: "<bug_fix | architectural_change | optimization | robustness | documentation_fix | test_improvement | acknowledged_deferred>"
      claim: "<what was wrong / what was decided>"
      verdict: "<accepted | rejected | acknowledged>"
      rationale: "<why — required for rejected/acknowledged>"
      files_affected:
        - path/to/file.rs
      actions:
        - "<concrete action taken>"
        - "<concrete action taken>"
```

Rules:
- The phase `title` must match the commit summary line (§7).
- One `topic` entry per distinct decision/fix in the task. A task with three changes gets three topics.
- `verdict: accepted` for implemented work; `rejected` with a `rationale` for things you evaluated and decided against; `acknowledged` for known limitations you're documenting but not fixing.
- Never edit or delete prior entries. The log is append-only history.

---

## 7. Commit format (match the existing history exactly)

Look at recent commits for the tone. The format is:

**Summary line** (imperative, concise, names the subsystems):
```
Cache and cleanup Taffy nodes; layout/render fixes
Support CSS positioning/insets and JS job cap
Refactor DOM unlinking and taffy error messages
```

**Body** — a bulleted list of concrete changes, grouped by subsystem when there are several, each bullet stating *what changed and where*:

```
 - Add an optional taffy::NodeId cache to Element and Text node data (and switch Text to a lightweight TextComputedStyle).
 - On node removal, remove the associated Taffy node from the taffy_tree to prevent an unbounded leak.
 - In layout, handle AvailableSpace::MinContent and ::MaxContent by using intrinsic widths (with a min of 1.0) so min/max content constraints produce sensible, non-zero sizes.
 - Update ARCHITECTURE.md to document the taffy_node cache.
```

or, for multi-subsystem changes:

```
Multiple cleanups and feature fixes across core modules:

- DOM memory / JS bridge
  - document.removeChild now proactively wipes detached subtrees that have zero JS handles; deferred batched reclamation still used otherwise.
  ...

- CSS/parser changes
  - SimpleSelector::Tag now stores crate::dom::LocalName ...
  ...

Overall intent: reduce duplicated code, fix CSS/tag handling, ...
```

Rules:
- Bullets start with ` - ` or `- ` and are specific (function names, file names, the *reason*).
- End with an "Overall intent:" line for multi-subsystem commits.
- No emojis, no hype, no "amazing/new powerful feature." State the change.
- One task per commit. The commit summary line must match the phases.yaml entry title.

---

## 8. The measurement protocol (for [MEASURE] tasks)

The project's methodology is the **cohort pass-rate loop**: progress is measured by how many *real saved pages* in a technology cohort pass acceptance checks, not by features shipped. A fix that helps one page but not the cohort is not progress.

The corpus lives in `fixtures/` (Cohort A: text-flow/articles, B: forms/search/login, C: JS-apps/chat), drawn from top-visited sites in the target market. The protocol is in `MEASUREMENT_PROTOCOL.md` (created by Task 0.3). When a task is marked [MEASURE]:

1. Run the desktop shell (`inoda-desktop`) on the named fixtures.
2. Answer the five protocol questions per fixture (READ / SCROLL / RESPOND / BREAK / FEEL).
3. Commit a `measurement.txt` per fixture with the answers.
4. The most-repeated FEEL tag across the corpus is the next technology gap.

The phase-closing question, answered by the human owner in `measurement.txt`: **"does this feel like a browser yet?"**

---

## 9. What to do when stuck

- **A test fails and you don't know why:** read the module doc comment and `ARCHITECTURE.md` first; the design rationale is documented there.
- **The plan and the code disagree:** the plan wins for direction, the code wins for current truth — and the discrepancy means a doc is stale; fix the doc in your commit.
- **You think a plan decision is wrong:** do not silently deviate. Note it, and ask the owner. The plan already survived fourteen rounds of adversarial review; a deviation needs the same scrutiny.
- **You're unsure whether something is in scope:** check the "Explicitly out of scope" list in §1. If it's not listed there and not in the plan, ask before building it.
- **Questions for the owner are always allowed.** Ask rather than guess on anything architectural.

---

## 10. Quick reference

| Thing | Location |
|---|---|
| The plan (what to build) | [`plans/implementation-plan.md`](plans/implementation-plan.md) |
| Engine source | `inoda-core/src/` |
| Architecture docs | [`inoda-core/ARCHITECTURE.md`](inoda-core/ARCHITECTURE.md), [`inoda-core/README.md`](inoda-core/README.md) |
| Decision log (append-only) | [`.brain/phases.yaml`](.brain/phases.yaml) |
| Dependency verdicts | [`plans/alternatives-research.md`](plans/alternatives-research.md) |
| Why the engine is what it is | [`plans/root-cause-critique.md`](plans/root-cause-critique.md) |
| The verified engine comparison | [`plans/deep-platform-comparison-v2.md`](plans/deep-platform-comparison-v2.md) |
| Build / test | `cd inoda-core && cargo build && cargo test` |
