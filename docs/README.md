# What these documents are, and which ones bind

Four kinds of document live here. **Binding** ones say how Strop must
behave; if code or a new design disagrees with one, that is a decision
to make openly, not a detail to code around. **Reference** ones explain
how something works or is operated. **Parked** ones describe work that
was proposed or put off, so nothing in them is true of Strop yet.
**Historical** ones record how we got here: useful for the why, never
for what is true today.

A binding document outranks the other three kinds. When two binding
ones disagree, the order is:

1. `design-principles.md`
2. `DECISIONS.md` and `editorial-foundations.md`
3. the document that governs the subject: its spec, or the `impl/`
   brief listed under Binding where there is no spec
4. `DESIGN.md`

Within a document, the later amendment wins. When a document's status
line disagrees with this page, trust this page, and fix one of them.

## Binding

| Document | Governs |
|---|---|
| [`design-principles.md`](design-principles.md) | The constitution |
| [`DECISIONS.md`](DECISIONS.md) | Architecture and standing product decisions |
| [`editorial-foundations.md`](editorial-foundations.md) | What the AI is for, and what it must never do |
| [`DESIGN.md`](DESIGN.md) | The overall UI architecture |
| [`golden-path.md`](golden-path.md) | The arc from first note to submitted piece |
| [`document-model.md`](document-model.md) | Spans, blocks, Markdown, edit semantics |
| [`file-compatibility.md`](file-compatibility.md) | Opening files, old and new |
| [`history-strip.md`](history-strip.md) | The history strip (v3) |
| [`asides.md`](asides.md) | Scraps and the graveyard; Scraps amended by [`impl/08-compost-fresh.md`](impl/08-compost-fresh.md) |
| [`inline-images.md`](inline-images.md) | Images in the prose |
| [`DESIGN.md`](DESIGN.md) §7, as amended by [`margin-card-dynamics.md`](margin-card-dynamics.md) §6, §8, §9 and §11-14 | Margin cards. The rest of the second file is background and deferred ideas |
| [`attention-motion.md`](attention-motion.md) | Timing, motion, interruption |
| [`color-language.md`](color-language.md) | What each colour means |
| [`iconography.md`](iconography.md) | The drawn marks |
| [`ux-glossary.md`](ux-glossary.md) | The words the interface may use |
| [`releasing.md`](releasing.md) | Releases, the updater, packaging, signing |
| [`impl/acceptance.md`](impl/acceptance.md) | Bug or design correction, and what "done" must survive |

A few features have no separate spec, so their `impl/` brief binds:
[the cold read](impl/05-cold-read.md) (with its
[law register](impl/cold-read/design-law.md) and
[adjudications](impl/cold-read/adjudications.md)),
[the omnibar](impl/06-omnibar.md),
[the door chip](impl/14-door-chip.md),
[the scrollbar](impl/15-scrollbar.md),
[book typography](impl/16-book-typography.md) and
[the keyboard map](impl/18-keyboard-map.md).

## Reference

- [`VISUAL-RIG.md`](VISUAL-RIG.md): screenshots and scripted runs
- [`gpui-fork.md`](gpui-fork.md): our Zed fork and how to re-sync it
- [`keymap-baseline.md`](keymap-baseline.md): native text-field idioms
- [`PERF.md`](PERF.md): performance baselines and what was learned
- [`impl/macos-signing.md`](impl/macos-signing.md): the signing runbook
- [`UPSTREAM-gpui-scale-bug.md`](UPSTREAM-gpui-scale-bug.md),
  [`UPSTREAM-gpui-windows-keyboard-layout.md`](UPSTREAM-gpui-windows-keyboard-layout.md):
  the analyses behind two fork patches

## Parked

- [`hardening-backlog.md`](hardening-backlog.md): prevention work
- [`cold-history.md`](cold-history.md): moving old history out of RAM
- [`system-voice-backlog.md`](system-voice-backlog.md): popups, setup
- [`impl/11-llm-repair-flow.md`](impl/11-llm-repair-flow.md): a
  proposal that was never approved

## Historical

- `ROADMAP.md` (phases A-D) and `PLAN.md` (phases E-H): finished
  build logs. `PLAN.md`'s shell principles are still cited, so check
  them before changing the shell.
- `papercuts-2026-07.md`, `BUG-HUNT-2026-06-15.md`,
  `FOLLOWUP-2026-06-16.md`, `perf-save-stall-2026-06.md`,
  `dependency-review-2026-06.md`, `tester-feedback-attention.md`,
  `writing-editing-checkpointing.md`: rounds of work, now closed.
- Everything else in `impl/`: briefs written before the code. Many
  still say "pre-review draft" or name a long-merged branch. Where one
  differs from its spec or the code, the brief is out of date.
- `research/`, `impl/compost-fresh/` and the rest of
  `impl/cold-read/`: evidence and critiques behind the decisions.
- `mockups/`: sketches, not specifications.
