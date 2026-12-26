# Changelog

All notable changes to Strop are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); Strop uses
[semantic versioning](https://semver.org/) once it stabilises (pre-1.0, minor
versions may still break things).

## [Unreleased]

### Removed

- Releases no longer carry the `-flathub.tar.gz` download. It was meant for a
  Flathub listing that will not happen; the other Linux downloads and NixOS
  are unaffected.

## [0.4.0] — 2026-12-26

The careful release. Most of it is about words that must not go missing: two
computers can write in one document and keep both sides, a save never lands
on something it has not read, and Markdown leaves as it arrived. Under the
page, Strop now stands on the published GPUI.

**On Windows, download this version by hand.** The updater in 0.3.0 to 0.3.2
fails on every update, so the copy you have can't fetch it.

### Fixed
- **A document changed elsewhere is merged, not overwritten.** If a sync
  service or another computer writes to a document that is open here, the
  next save brings both sides' words together: text, formatting, notes,
  Scraps and graveyard. The titlebar says so, and the other version stays
  whole in History. A file that has nothing in common with this document is
  left alone, and this one goes on as a "separate copy" beside it. (A
  "conflicted copy" that the service itself puts beside the document is a
  file of its own, and stays one.)
- A save that a crash or a power cut stopped at the last step is kept: a day
  later, words the document never got appear beside it as “(recovered)”. If it
  was the first save of all, they do the next time that document is opened.
- Two computers saving into one shared folder at the same moment can no longer
  leave a half-written document there.
- Two versions that turned the same line into different things (a heading
  here, a quote there) keep this window's, and the other version is in
  History.
- **One window per document holds up**: across a rename, across two launches
  at the same instant, and before a new document's first save.
- **Markdown comes back as it went out.** Words that look like markup
  (`1986. A good year`, `# `, `<u>`, `&amp;`), nested lists, line breaks in
  quotes and lists, footnotes of several paragraphs, code with backticks in
  it, addresses with spaces or brackets, and bold that starts or ends
  mid-word all changed or fell apart in an exported file. On import, tables
  and HTML keep their lines, `<b>`, `<i>` and `<br>` count, a picture no
  longer brings an empty paragraph with it, and Windows line ends are fine.
- **Export as Markdown** asks before replacing a file it did not write — most
  often the very `.md` the document was imported from.
- Exported pictures never replace a file already in the `.assets` folder, and
  renaming a document never replaces one that appears under the new name at
  that moment.
- **macOS shortcuts are a Mac's.** ⌘ instead of ⌃, with ⌥ for words, ⌘ and
  the arrows for lines and the document, the ⌃A/⌃E/⌃K/⌃Y layer, and ⌘W, ⌘M, ⌘H,
  ⌘Q and ⌘, as in any other app. Home, End and the page keys scroll and leave
  the caret alone. Where a plain swap would have run into the
  system: find and replace is ⌥⌘F, a margin note ⌥⌘M, history ⌘Y, a footnote
  ⇧⌘F, a quote ⌥⌘B, lists ⌥⌘U and ⌥⌘O, the formatting menu ⌘T. Menus, tooltips, the keyboard
  map and the welcome guide show the shortcuts of the system they run on.
- The welcome guide no longer describes an outline and an “End Session” that
  are gone.
- **Put back** gives a passage its space again when the gap it left was
  closed, instead of running two words together. A whole scrap comes home as
  a paragraph of its own.
- An export, copy, rename or file dialog that fails says so in the titlebar;
  it used to tell only the terminal.
- An uncaptioned picture no longer vanishes when the words beside it are set
  aside, put back or moved home, when it is alone in Scraps, or when its
  caption is given a `# `.
- Undoing a heading, bold or note change counts as a change: closing right
  after it could keep the undone version in the file.
- **Save a Copy** of a Markdown file that has not been edited yet has its
  text in it; the copy was blank.
- Saving works on a Mac's network shares and in VirtualBox shared folders,
  where every save reported a failure. On Windows, documents from the oldest
  versions of Strop can be saved again.
- Flatpak before 1.13 threw away undo and recovery copies at quit.
- Pasting formatted words onto a picture no longer deletes the picture, and
  words copied out of a caption no longer turn a paragraph into one. Pasting
  over a long passage keeps the passage in the graveyard, as typing over it
  always did.
- A picture added just above Scraps leaves the caret in the piece: the next
  words went into the line between the two. Several pictures pasted at once
  stay together, and one still loading while you read an older version waits
  until you are back.
- **Replace All** leaves alone a match that begins in the piece and ends in
  Scraps, where it used to join the two.
- Editing or emptying a margin note can be undone.
- A version you restored is recorded with its formatting and pictures, not
  only its words. Naming an older version no longer disarms Restore, and a
  name still being typed when the window closes is kept.
- Selecting words in an older version longer than the present one could crash
  Strop, or copy the wrong words.
- Renaming a document never takes along a file that someone else put under
  its old name.
- A Markdown import is no longer added to a document that arrived beside it
  at the same moment.
- **Save a Copy** works when the document itself cannot be saved.
- Looking at an older version, no command changes the present text any more.
  Footnote, Send to the Graveyard, Replace, Add Margin Note, Backspace on a
  heading and composed input (dead keys included) all could.
- **Insert Footnote** no longer deletes the selected words; the number lands
  after them. With Scraps in the document, the definition stays with the
  piece, so it is exported too.
- **Styles stay on their own paragraphs after a hard line break.** One break
  from imported Markdown (or text pasted from a PDF or an old Mac) shifted
  every heading, list and picture below it by a paragraph on the page, in
  History and in Compare. A hard break now also looks like one: a new line
  with no paragraph gap.
- **Documents no longer balloon as you write.** The undo history was written
  into the file whole on every autosave: a few hours on a short essay could
  make megabytes. It now waits in Strop's own state folder, so undo after a
  reopen works as before on this computer, and does not travel with the file.
- **Replace All** replaces every match, not the first 500, and one undo takes
  it all back. A bold word stays bold when it is replaced.
- Deleting a whole heading, quote or list item no longer turns the paragraph
  below into one.
- Sending the words just above an uncaptioned picture to the graveyard no
  longer deletes the picture with them.
- An update that was downloaded but not yet installed no longer replaces a
  newer Strop you installed by hand in the meantime.
- A server that stops answering no longer ends update checks until Strop is
  restarted.
- **macOS:** a return to the previous version that was cut short no longer
  blocks every later update.
- **Windows: updates install again.** Versions 0.3.0 to 0.3.2 fail while
  staging every update. The copy you have can't fix itself: download this
  version by hand once.
- Typing with an input method or a dead key over a long selection sends the
  selected words to the graveyard, as plain typing does. The caret inside
  the text being composed lands where the input method puts it.
- Moving the caret across a hard line break from imported Markdown no longer
  crashes, nor does setting that line aside.
- A copy can be saved even when the document itself cannot be.
- Saving follows a symlinked document and keeps its file permissions.
- Escape closes the "could not be saved" dialog.
- **Pictures take their place at once.** The text no longer jumps while a
  document full of them opens, and only the ones near the page are kept
  unpacked in memory: forty large photos need some 700 MB less.
- On Wayland and Windows a maximized or fullscreen window opens that way
  again and still remembers its smaller size; on macOS a fullscreen one does.
- **Windows:** the Maximize button also restores a maximized window.
- **The titlebar behaves like one.** On Linux and macOS a double-click does
  what it does in other windows, and on Linux a right-click opens the
  window menu.
- The editor menu opens under its button, not to the right of it.

### Added
- **A Nix package**, for NixOS: the flake now builds Strop itself, with its
  fonts, icon and `.strop` file type in place. Follow
  `github:kirushik/strop/stable`, which always holds the latest release. Like
  the other Linux packages it never updates itself; About says when a new
  version is out.

### Changed
- **Strop is built on the published GPUI 0.3**, no longer on a fork of Zed. The
  one visible trace is in line breaks, which follow Unicode's rules now: a
  hyphenated word like “кто-то” may break after its hyphen. The download is
  about 5 MB bigger, for picture formats and SVG text that GPUI brings along.
- **macOS 12 or later** is needed now; GPUI no longer draws on macOS 11.
- On Linux the window buttons stand where the desktop puts them, and one the
  desktop does not use is not shown: a stock GNOME shows the close button
  alone.
- **Updates carry a second signature**, made with a post-quantum key. 0.4
  accepts either one; a later version will accept only the new.
- Strop follows the system's "reduce motion" setting. `reduce_motion` in the
  settings file, true or false, still has the last word.

## [0.3.2] — 2026-10-28

A hotfix: Strop opens on macOS again, and the dependencies step past this
autumn's security advisories.

### Fixed
- **macOS**: Strop opens again. The 0.3.x app bundle was signed and
  notarized but its `Info.plist` never declared itself an application
  (`CFBundlePackageType`), so Gatekeeper refused every launch with
  "Apple could not verify Strop is free of malware". The release job
  now checks the bundle the way a double-click does, so this can't
  ship green again. If 0.3.0 or 0.3.1 never opened for you, download
  0.3.2 by hand — the copy you have can't start, so it can't update
  itself either.

### Changed
- Security updates: the TLS stack behind update checks (rustls,
  rustls-webpki, webpki-roots) moves past six advisories, and the
  parser behind opening and pasting Markdown (pulldown-cmark) past
  RUSTSEC-2026-0414 — which needs a parser option Strop never turns
  on, but the patch release carries other fixes too.

## [0.3.1] — 2026-08-11

A settling-in release: Strop takes its seat in the desktop's own furniture —
recent files, dock menus, jump lists — grows a Flathub-ready shape, and files
down a fistful of sharp edges.

### Added
- **Flatpak** — releases now ship a `flathub`-channel tarball, and
  `packaging/flatpak/` carries the Flathub manifest that repackages it:
  portal-only sandbox (no blanket filesystem access), Wayland-first, and
  once the app is on Flathub each new release is picked up by Flathub's
  update bot automatically.
- **A citizen of your dock** — Strop now feeds the desktop's own recent-files
  machinery: the Dock menu on macOS, the taskbar jump list on Windows, and
  the freedesktop recent list on Linux (written carefully — other
  applications' entries, private flags and all, are preserved to the byte).
  The launcher's right-click menu gains "New Document" on Linux and macOS,
  Windows taskbar pinning and grouping key off a proper application
  identity, and launching from the GNOME shell no longer flashes a
  placeholder cog before the Strop icon arrives.

### Fixed
- `strop --version` now prints the version, commit and channel, and
  `--help` prints usage. Both used to be treated as filenames: Strop
  opened a blank document *named* `--version` and sat there. Any option
  Strop doesn't recognise is now refused by name instead of quietly
  becoming a file, and `--` ends option parsing, so a document genuinely
  called `--version` still opens via `strop -- --version`.
- **macOS**: renaming a document no longer slides the name field underneath
  the traffic-light buttons when the titlebar runs out of room.
- **Linux**: the GNOME apps-overlay search no longer shows Strop iconless —
  the scalable icon opened with a long comment that format sniffers
  couldn't see past, so the theme engine kept picking an "unrecognizable"
  SVG over perfectly good PNGs.
- Hovering the window controls paints a small rounded square around the
  mark instead of a full-height sliver (most visible in the About and
  keyboard-map windows).
- The background save worker is now joined when its editor closes, so
  "the editor is gone" means everything it had queued has genuinely
  reached disk first.

### Changed
- **Every Linux build now tells you about updates** — deb, rpm, and (one day)
  Flatpak installs get the same quiet About line and "Check now" button as
  the tarball; package-manager builds say plainly that the new version
  arrives through your package manager, and never download anything
  themselves. A "Check for updates" entry joins the command palette on
  builds where checking exists.
- **The Linux packages are now named `strop`**, not `strop-app` — with the
  proper Conflicts/Replaces/Provides (deb) and Obsoletes (rpm) so an
  existing strop-app install upgrades cleanly instead of coexisting.
- Dependency refresh: the icon pipeline moves to current resvg/ico/icns,
  the test-side minisign signer to 0.9.1 (production signature
  verification is unchanged), plus a workspace-wide sweep of compatible
  updates — which also retired the unmaintained `rustybuzz` from the
  dependency tree, and later the file-locking crate too: the update lock
  now speaks to the standard library's own file locks.

## [0.3.0] — 2026-07-22

The shipping release. Strop used to arrive as a bare binary in an archive;
0.3.0 makes it something you install, something that proves where it came
from, and something that keeps itself current. Real packages on every
platform, macOS builds signed and notarized, every artifact carrying a
verifiable build attestation, quiet self-updates checked against a signing
key baked into the app — and, underneath, a draft that backs itself up
before anything else touches it. The writing room moved too: footnotes
reached the book page, the keyboard map got a room of its own, and the
clipboard finally carries structure.

### Added
- **Quiet self-updates** — builds installed from GitHub releases check for
  a new version in the background and say so in one calm line. The update
  manifest is signed (minisign) and verified against a public key compiled
  into the binary — no key on disk, no env var, nothing to misplace.
  Downloads are size-capped, verified by hash, staged, and applied on the
  next start; a failed attempt is remembered and never retried in a loop.
  Package-manager builds never self-update.
- **About** — a real colophon: version and commit, the licenses Strop
  stands on, and a "check for updates" that shows what it's doing. Opens
  from the palette.
- **Real packages** — `.deb` and `.rpm` with desktop entry, icons and file
  association; a signed, notarized macOS `.dmg`; a Windows installer with
  honest uninstall. Runtime assets (the reading-room fonts, hyphenation
  patterns) ship beside the binary in every one of them.
- **Provenance you can check** — every release asset carries a GitHub
  build attestation (`gh attestation verify`), and macOS builds are
  Developer-ID signed and stapled. Windows binaries are unsigned this
  release — SmartScreen will warn, and the README says so plainly instead
  of pretending otherwise.
- **Backup at open** — before a document is touched, the previous on-disk
  state is preserved; the ledger survives torn writes and crashes
  mid-save. The draft is sacred.
- **The keyboard map's own room** — the shortcut map left its overlay and
  became a window you can keep open beside your work.
- **Footnotes on the book page** — the reading room renders footnote
  definitions by print convention, at the foot of the page they belong to.
- **A clipboard that keeps structure** — what you cut is what you paste:
  headings, lists, code and captions survive the round trip, in and out.

### Changed
- **One identity everywhere** — the app is `cc.pimenov.strop` across
  desktop entries, bundles, installers and the single-instance socket.
- **The dock under law** — the editor's dock parks gracefully at either
  rail and rides the history scrub instead of fighting it.
- **Welcome, brought current** — new sections for pictures, scraps and
  the reading room; the strip explained as the seek bar it is.

### Fixed
- Files opened through portals (Flatpak-style document mounts) resolve to
  their real paths at every door — the file stays where you put it, and
  a moved or renamed draft no longer risks saving to a stale location.
- Wrapped lines in the reading room hold their punctuation at the break.
- Footnote reserves respect their bounds; the two-page spread no longer
  copies the book's convergence behaviour where it shouldn't.
- The keyboard-map window earned correct chrome: client-side decorations
  where the compositor offers none, one quit path, the right display.
- Margin chrome shares one geometry; the active band's bottom edge sits
  exactly on the squiggle it belongs to.

## [0.2.0] — 2026-07-15

The interface release. The writing–editing–checkpointing loop that 0.1 kept in
a sidebar got its real shape: a scrubbable history strip, places for text that
isn't (yet, or anymore) manuscript, a formatting toolbar that answers to the
selection, and a book-typography reading room. Underneath it, the engine
stopped stalling on real, long-lived documents. macOS text rendering is fixed —
this is the first release verified by an outside macOS tester. Binaries are
still unsigned, and Linux (Wayland) remains the primary runtime-tested platform.

### Added
- **The history strip** — the history sidebar grew into a scrubbable strip
  along the top edge of the page: drag it like a seek bar to move through the
  document's whole past, at one fixed time scale, with your absences shown as
  quiet recessed wells rather than gaps to feel guilty about. Restoring an old
  version is one click, and always undoable.
- **Compost and graveyard** — two places for words that aren't manuscript. The
  compost rail (left) is where ideas, clippings and todos live until they're
  promoted into the draft; the graveyard (document footer) automatically
  catches every paragraph you cut, so deletion is never a silent loss — "Put
  back" returns it whole, with its own formatting. Both are plain text:
  editable, selectable, formattable.
- **Selection flanks** — select anything (mouse *or* keyboard) and a small
  formatting grid appears beside it — bold, italic, highlight, headings, link —
  with selection actions on the other flank: add a note, set aside, send to
  the graveyard, ask the editor about this. `ctrl-.` jumps into it from the
  keyboard.
- **The editor button** — one titlebar home for everything AI: request a
  believing, developmental or line read, see what the editor is doing in plain
  words — **Reading** or **Away** — and find results counted honestly
  ("1 read ready", "0 new") instead of appearing as mystery badges.
- **The omnibar** — the top-center control is now a real search field: text
  search, heading jump (`@`), commands (`>`), results hanging live from the
  field's own edge.
- **Margin cards, packed and paced** — your own margin notes and the editor's
  cards now share the right margin, visually distinct (warm vs. cool), packed
  to never overlap, and paced: results arriving mid-sentence wait for a lull
  in your typing before they animate in, and an over-full margin recedes cards
  in place to one line instead of hiding them. Off-screen cards show as
  clickable counts. Honest motion: your own material never fades or slides.
- **Cold read** — a reading room for your finished draft: book typography
  (URW Bookman), justified and properly hyphenated, no caret, pages that flip
  instead of scroll. You read, and file reactions in the margin — the room
  keeps you from fiddling with sentences when the job is judging the whole.
- **Inline images, done right** — pasted or dropped images are furniture now:
  ordinary text editing can't merge prose onto them, clone them, or silently
  delete them; removing one is a deliberate, staged act. The caption is real
  prose on the image's own line, not a hidden field.
- **The editor speaks your language** — an editorial read now detects the
  manuscript's dominant language and writes its margin commentary in it
  (quotes stay byte-exact). The reply pipeline recovers valid cards from
  partially malformed model output, runs one bounded repair round for the
  rest, and reports failures truthfully (refusal, length stop, invalid JSON)
  instead of guessing.

### Changed
- **History is instant.** Versions record their full state when sealed instead
  of being replayed on demand: opening history on a 13-checkpoint document
  went from 71 s to 190 µs, and restore is immediate even on old files.
- **Saves got honest.** A save with no changes writes zero bytes; saving runs
  off the UI thread so typing never stalls behind it; a failed final save
  keeps the editor alive and recoverable instead of losing the last words.
- **One color language.** Warm amber is always you, cool blue is always the
  machine, drained neutral is stale, red is reserved for errors, sage for a
  goal reached — across cards, strip, selection and flashes.
- **Highlight and strikethrough now mark a fixed extent** — typing at their
  edge no longer grows them (bold/italic/underline still extend as you type,
  matching every other editor). If highlights seemed to "follow" your typing
  before, that was a bug, not a feature.
- **Every text field behaves the same** — note composer, rename, session goal,
  checkpoint name, reaction input: real caret and selection, commit on a
  deliberate gesture, and no field silently closes because focus blinked
  (Alt-Tab and keyboard-layout switches no longer eat your half-written note).
- **The margin scrolls on its own** when it overflows, without moving the page.

### Fixed
- **macOS: text was invisible** (#10). The build was missing the `font-kit`
  feature on `gpui_platform`, so macOS shaped text but painted no glyphs —
  caret and selection moved over an empty page. One feature flag; verified by
  the reporting tester on a real Mac.
- **Multi-second stalls on real documents**, three separate causes, all
  variants of treating history as a routine read: the idle-save asset scan
  (6.8 s → 24 ms), history-sidebar open (71 s → 190 µs), and a hidden
  formatting-marks cost that taxed open and save (4.7 s for 5.7 KB of prose —
  gone).
- **A 4.8 MB file for 5.7 KB of prose** — idle saves rewrote every channel
  every time; now guarded by change fingerprints, and bloated files from
  0.1.x compact themselves at open (4.77 MB → 82 KB, cold open 5.8 s → 4.9 ms,
  with a `.pre-compact.bak` safety copy).
- **Letter shortcuts under non-Latin keyboard layouts** (e.g. `Ctrl+Shift+P`
  on Cyrillic) — fixed in the gpui fork, now on all platforms.
- **Glyph corruption after a display-scale change** (moving the window to a
  differently-scaled monitor) — fixed in the gpui fork.
- **Editing could corrupt images**: Delete could merge text onto a picture's
  line, Enter could clone the picture onto both halves of a split, Backspace
  could silently swallow it. All walled off by the furniture model.
- **A margin-note draft could leak onto an AI card**, and the composer showed
  only the first line of a multi-line note.
- **Redo wasn't invalidated on every path that should clear it.**
- **U+2028 in imported Markdown discarded block formatting** — the line
  separator is now modeled as a real hard break; import and export agree on
  what a hard break is.

### Internal
- **gpui fork rebased onto Zed stable v1.10.2** (from a June main snapshot),
  carrying four patches: Windows layout-independent letter keys, per-glyph
  scale context (the Wayland scale fix), image-format trimming, and opt-in
  SVG text rendering — the last lets Strop drop `rustybuzz` entirely
  (RUSTSEC-2026-0206). See `docs/gpui-fork.md`.
- A separate `dist` build profile (thin LTO, stripped), a trimmed dependency
  tree, tightened `cargo-deny`, Dependabot now watching actions and cargo,
  and faster CI on all three platforms.
- The undo engine shares side-state structurally (`Arc` + copy-on-write):
  the 5,000-block stress fixture went from ten million map clones to one
  live allocation. In-session undo depth remains uncapped; only the
  persisted cross-session tail was trimmed.

## [0.1.1] — 2026-06-19

Windows papercuts and layout-independent shortcuts. Still unsigned, and only
Linux (Wayland) is runtime-tested.

### Fixed
- **Windows: no stray console window** — the GUI release no longer opens a
  black console window beside it.
- **Windows: one title bar, and it drags** — the app's own title bar is no
  longer stacked under a native one, and the window drags from it (not only the
  native strip); the title-bar buttons stay clickable.
- **Shortcuts work from any focus** — `Ctrl+Shift+P` and the other menu
  commands now fire while the command palette, a margin-note field, or the AI
  settings panel is focused — not only when the document has focus. (All
  platforms.)
- **Keyboard-layout-independent shortcuts on Windows** — letter chords like
  `Ctrl+Shift+P` fire under non-Latin layouts (e.g. Cyrillic), matching the
  existing Linux behaviour.
- **Open / reveal work off Linux** — "Reveal in Files", opening `config.toml`,
  and the "Get a key" link use each OS's native handler instead of Linux-only
  `xdg-open` / `gdbus`.

### Internal
- gpui patches — the Windows keyboard fix and the Wayland scale-change glyph
  workaround — are consolidated onto a single zed fork rev. The vendored
  `gpui_wgpu` crate and its `[patch]` override are removed; see
  `docs/gpui-fork.md`.

## [0.1.0] — 2026-06-17

The first rough, early cut. Strop is a writer's editor built on the thesis that
the machine should **diagnose, never prescribe** — you write every sentence, and
the AI reads your draft the way a sharp editor would, naming what isn't working
as a question in the margin.

This is an MVP: a working, deliberately rough demonstration of every necessary
feature, end to end. Only **Linux (Wayland)** is runtime-tested; macOS and
Windows binaries build and pass a headless launch smoke but are otherwise
unverified and unsigned.

### The editorial core
- **Diagnosis pass** (`ctrl-shift-d`): a depth-selectable editorial read
  (developmental / line / copy) that returns named problems as questions in the
  margin and never replacement text. Quotes are anchored against the current
  draft; dismissed diagnoses are never re-raised on the same span; the whole
  pass is one undoable transaction.
- **The door** (`ctrl-shift-r`): a per-session Drafting/Reviewing lens. Drafting
  quiets the editorial margin to a thin rail; Reviewing shows the cards. Your own
  notes are never hidden. Reviewing enforces the developmental → line → copy
  order.
- **Believing mode** (`ctrl-shift-b`): Elbow's believing game as a pass — named
  working moves and the draft's center of gravity, praise-adjectives banned.
- **Bring your own model**: any OpenAI-compatible chat API — OpenAI, OpenRouter,
  Poe, a local Ollama, Anthropic-compatible endpoints. A pass only ever sends
  text to the provider you choose; point it at a local model and nothing leaves
  the machine. First-launch onboarding offers a key-free local path when Ollama
  is present.
- **Margin annotations** (`ctrl-m`): your own notes alongside the AI's, with a
  Google-Docs-style margin solver and bidirectional anchor/card activation.

### Writing surface
- Rich text with a PT superfamily face stack (PT Serif body, PT Sans headings,
  PT Mono code), bold/highlight, and durable formatting persisted as Loro
  Peritext marks.
- Block model: paragraphs, headings 1–3, quotes, lists, dividers, code blocks,
  footnotes — with Markdown-style block commands and keyboard toggles.
- Language-aware typography applied as you type (quotes, em dashes, non-breaking
  spaces), each substitution undoable with a single keystroke.
- Find and replace (`ctrl-f` / `ctrl-h`) with live match highlighting.
- Images: paste and file-drop, privacy-preserving import (EXIF-stripping),
  content-addressed and deduplicated in-file.

### Files & history
- One self-contained `.strop` file per document, auto-saving, carrying the entire
  editing history — undo survives restarts.
- Markdown import and export (byte-exact roundtrip; assets exported alongside).
- Named checkpoints (`ctrl-alt-s`) and a reading-order history view
  (`ctrl-alt-h`) with word-level inline diff and restore-as-forward-edit.
- A descriptive voice-drift indicator (stylometric proxy) between any checkpoint
  and the current draft — drift signals, never an identity claim.

### Platform & project
- Linux (Wayland) desktop shell on a vendored, patched gpui 0.2.2.
- Single-instance-per-file handling; window bounds remembered across launches.
- Configuration via `~/.config/strop/config.toml`.
- GPL-3.0-or-later. Supply-chain gating (cargo-deny) and three-OS CI.

[Unreleased]: https://github.com/kirushik/strop/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/kirushik/strop/releases/tag/v0.4.0
[0.3.2]: https://github.com/kirushik/strop/releases/tag/v0.3.2
[0.3.1]: https://github.com/kirushik/strop/releases/tag/v0.3.1
[0.3.0]: https://github.com/kirushik/strop/releases/tag/v0.3.0
[0.2.0]: https://github.com/kirushik/strop/releases/tag/v0.2.0
[0.1.1]: https://github.com/kirushik/strop/releases/tag/v0.1.1
[0.1.0]: https://github.com/kirushik/strop/releases/tag/v0.1.0
