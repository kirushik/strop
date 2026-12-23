# Working on Strop

*(Read by every coding agent: Claude Code and Codex load this file
directly. Most of it binds everyone; the last section binds only
delegated workers. Rationale lives in `docs/`, indexed by
[`docs/README.md`](docs/README.md).)*

Strop is a desktop writing app in Rust on GPUI, where the AI diagnoses
and never writes. It holds people's manuscripts: losing or damaging
text is the worst thing a change can do.

## Toolchain

Use the flake's dev shell. It has the pinned compiler, the gpui
libraries, the visual rig and the supply-chain tools:

```
nix develop -c cargo <args>
```

- If your agent runs commands in a sandbox, the rig and the socket
  tests still need Unix sockets. "rig didn't render" inside a sandbox
  says nothing about your change.
- Without Nix, `rustup` reads `rust-toolchain.toml`; system packages
  are in `DEVELOPMENT.md`.

## Code map

- `crates/strop-core`: the engine, which never imports the UI.
  `document.rs` (text, spans, blocks, notes), `buffer.rs` (rope,
  undo), `store.rs` (the `.strop` file, on Loro), `journal.rs`
  (edit history), `markdown.rs`, `diagnose.rs` and `llm.rs` (AI).
- `crates/strop-app`: the GPUI shell. `editor.rs` holds the editor's
  state, and `editor/` its concerns, one file each (`saving.rs`,
  `margin.rs`, `scraps.rs`, `time_strip.rs`…). `commands.rs` is the
  one table of user-facing commands and `keys.rs` turns their chords
  into each system's; `strip.rs` is the history strip, `bookpage.rs`
  the cold read, `theme.rs` every meaningful colour, `smoke.rs` the
  scripted-input harness.
- `xtask`: release assets and packaging. `script/` is release
  tooling; `scripts/` is the visual rig.
- `gpui` comes from crates.io; the root `Cargo.toml` says what to mind
  when bumping it (`docs/gpui-fork.md` is about the fork we had before).

## House rules

- **Never run a formatter.** The tree is hand-formatted, and `cargo
  fmt` rewrites ~1300 untouched lines. Match the surrounding style:
  comments wrap at ~72-76 columns and cite spec sections the way the
  neighbouring code does. No drive-by reflows or import reordering.
- **Never mutate app state while drawing.** It corrupts frames on
  Wayland. Use the helpers in `draw_guard.rs`; `clippy.toml` bans the
  raw calls.
- **Make the smallest change that fixes the behaviour.** Refactors
  are separate tasks.
- **Specs are law.** `docs/design-principles.md` is the
  constitution, and feature specs govern their features. If a change
  conflicts with one, stop and say so; never diverge silently.
- **Tests:** unit tests live in-module under `#[cfg(test)]`, named in
  the voice of their neighbours; `strop-core`'s property, corpus and
  robustness tests are in `crates/strop-core/tests/`. Never weaken,
  delete or `#[ignore]` a test to make a change pass.
- **Never run `cargo clean`** or delete `target/`. A cold run of the
  checks below takes about 11 minutes.

## Checks

Run the most targeted test while you work. A code change is done when
all of these pass, clippy included, because CI denies warnings:

```
export RT=$(mktemp -d)
nix develop -c env -u DISPLAY -u WAYLAND_DISPLAY XDG_RUNTIME_DIR=$RT \
  bash -c 'cargo clippy --workspace --all-targets -- -D warnings &&
    cargo test --workspace &&
    cargo build -p strop-app && bash scripts/rig-check.sh'
```

The rig is not in CI, so nobody else will run it. For a visible
change, also take a screenshot with `scripts/wshot.sh` and look at it
(`docs/VISUAL-RIG.md`).

**If `Cargo.lock` changed**, also run these in the dev shell, against
the real cargo cache:

```
cargo deny check
cargo about generate --locked about.hbs -o assets/third-party-licenses.txt
```

Commit the regenerated file. `cargo update -p X` can move unrelated
crates, so read the lockfile hunks, not the diffstat.

Report each command with its real result. "Failed" and "not run" are
fine answers; calling an unrun test passed is not.

## Protect the desktop

Never run the app or the tests with the inherited display environment.
They can open windows on the developer's screen, take their
keystrokes, or reach their running Strop through its socket. The `env`
line above prevents all three.

`wrun.sh` and `wshot.sh` isolate themselves. `wflip.sh` and
`wmigrate.sh` do not: they pick a socket from `$XDG_RUNTIME_DIR`, so
give them the same private one. Never launch sway or the binary
against a compositor by hand.

## Git (the main session)

- Commit only when asked, on a branch, never on `main`. Stage files by
  name.
- Commits on `main` must be signed. If you can't sign, leave the
  commit unsigned and say so; the person you work for signs it before
  pushing.
- Push only when asked.
- Never rewrite a pushed commit. Add a new one.
- PRs land as merge commits, because rebase-merge strips signatures.
- Subjects are plain sentences about what is now true ("The lockfile
  steps off a yanked async-executor"); the body says why.
- User-visible changes get a line under `[Unreleased]` in
  `CHANGELOG.md`.

## Delegated workers

This section applies if another agent gave you a brief (Codex workers,
for example). The brief sets scope and acceptance, and the coordinator
owns everything else:

- Don't touch git metadata: no commit, stage, stash, branch, tag,
  fetch or push.
- Don't use the network, install anything or change dependencies
  unless the brief says so.
- Don't edit `docs/` unless the brief says so. If the fix needs a file
  outside the brief's list, report that instead of widening the scope.
- If `cargo` is not on your PATH, or the environment blocks a check,
  report it. Don't work around it.
