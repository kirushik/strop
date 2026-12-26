# Releasing, updating, and becoming an app

*Drafted 2026-07-18 for the 0.3.0 "non-product" round. Research grounding: four
deep-research passes (signing, update frameworks, Linux channels, update UX /
installers) on July 2026 state of the world; primary-source precedents: Zed's
release + auto-update pipeline (readable in our fork checkout), Obsidian's
update model, Scrivener's migration model, Flathub's Zed manifest. Reviewed
adversarially by Sol (read-only, 2026-07-18, three rounds to full concur —
§14). Status: AGREED SPEC — Kirill's decisions recorded 2026-07-18
(identity = cc.pimenov.strop, backup-visibility law, OBS skipped, mark =
AI calibration round); Windows signing is an empirical race (Azure attempt
vs SignPath application), not an open decision.*

## §0 Philosophy: the release surface is product surface

Everything in `design-principles.md` applies past the window's edge. The
updater is the sharpest test of P1 (*the tool never wants anything*) we have
yet faced: an auto-updater is the one component whose default posture, in
every mainstream app, is to want something — attention, a restart, a click.
Ours gets none of that. Concretely:

- **The updater never interrupts.** No toast, no badge on the writing surface,
  no restart prompt. Its entire visible existence is a status line inside
  About.
- **A new version is applied only across a launch boundary.** The binary the
  writer is typing into never changes under them.
- **The verb has an inverse** (P9): one previous binary is kept, and every
  format migration leaves a restorable original (§6) — the inverse covers the
  *documents*, not just the executable (see the rollback contract in §4).
- **The update machinery never touches user files.** Schema migration is the
  *document's* affair, governed by §6, and is consent-shaped, not
  update-shaped.

And one release-side principle: **no infrastructure**. GitHub (Releases CDN +
Actions) is the only server. Anything that requires a machine of ours to stay
up — TUF timestamp re-signing included — is out (see §4).

## §1 R1 — One identity, decided once

Windows AUMID, macOS `CFBundleIdentifier`, the Linux `.desktop` basename, the
Wayland `app_id`, and the Flathub app ID should all be **one reverse-DNS
string**, because dock grouping, file association, and store verification all
key on it, and two of the three platforms make it effectively immutable
(Flathub IDs are forever; changing a macOS bundle id orphans user defaults
and permissions).

There is a third candidate the first draft missed: **the storage identity
already exists.** `paths.rs` fixes `ProjectDirs` to `cc.pimenov.strop` —
domain-backed (pimenov.cc is ours), and Linux already normalizes the app
component to plain `strop` for XDG dirs. Options:

1. **`cc.pimenov.strop`** — costs nothing, Flathub-verifiable today via a
   `.well-known` file on pimenov.cc, and desktop/storage identity become one
   string with **zero migration**. Counterargument: it brands the app to a
   personal domain forever; if Strop ever deserves its own home, the Flathub
   ID won't follow it.
2. **Buy a project domain now** (`strop.dev` / `strop.app` / …, ~$20/yr) →
   `dev.strop.Strop`. Cleanest brand; requires deciding the storage-identity
   question below.
3. `io.github.kirushik.strop` — free, but couples the ID to GitHub instead of
   a domain we control; strictly dominated by option 1. Rejected.

**Storage identity (Sol F11):** whatever is chosen for the *desktop* identity,
`ProjectDirs` must either stay `cc.pimenov.strop` forever (documented as a
frozen legacy namespace) or move in the same commit. The installed base today
is Kirill plus a handful of testers, so aligning now is nearly free (a
one-time if-old-dir-exists move on macOS/Windows; Linux needs nothing) — and
it is the *last* moment that is true. Under option 1 the question dissolves.
If option 2 is chosen, the move gets a real contract before Phase A code:
old/new path pairs, both-exist conflict rule (old wins, new renamed aside),
idempotence, and a test — not a hand-waved "one-time move" (Sol, F11
concurrence condition).

**DECIDED (Kirill, 2026-07-18): option 1 — `cc.pimenov.strop`.** No storage
migration anywhere. In one commit: Wayland `app_id` (currently `"strop"` in
`main.rs`), `.desktop` basename, macOS `CFBundleIdentifier`, and Windows
AUMID all become `cc.pimenov.strop`; the macOS document UTI follows suit as
`cc.pimenov.strop.document`.

## §2 R2 — Artifact shapes: ready-to-launch, per platform

### macOS: a real `.app` in a `.dmg` — non-negotiable

A bare Mach-O in a tar.gz fails every macOS requirement except "executes":
no Dock icon/name, no `Info.plist` → no `.strop` association, and it cannot
be notarization-stapled. Sequoia removed the right-click→Open bypass, so an
unsigned download is effectively locked for normal users.

- Build the bundle with a **hand-rolled CI script** (~60 lines: `Contents/
  {MacOS,Resources}`, `Info.plist` with `UTExportedTypeDeclarations` for
  `cc.pimenov.strop.document` / `.strop` + `CFBundleDocumentTypes` role
  Editor rank Owner, icns, binary). Zed maintains a cargo-bundle *fork* — the signal that
  upstream isn't sufficient; our needs are small enough to skip the tool
  entirely.
- `.dmg` via `hdiutil create -format UDZO` with the `/Applications` symlink.
- arm64-only, as today. Intel stays cut until someone asks; universal-by-lipo
  is a known recipe if they do.

### Windows: per-user Inno Setup installer + portable zip

- **Inno Setup, `PrivilegesRequired=lowest`**: installs to
  `{localappdata}\Programs\Strop`, Start-menu shortcut, `.strop` association
  (HKCU ProgId, `ChangesAssociations=yes`), Add/Remove entry. No UAC ever —
  which is also what lets the updater swap the binary without elevation.
  Inno over NSIS: same capabilities, saner language; over WiX/MSI: MSI's
  component/repair model actively fights self-updating apps; over MSIX:
  sideload requires a machine-trusted cert (admin once) and its own updater.
  Over Velopack's Setup.exe: see §4 — we don't take the framework, so we
  don't take its installer. (The ARP entry's displayed version is stamped by
  the installer and will drift as the exe self-updates; the updater rewrites
  the HKCU uninstall key's `DisplayVersion` as part of a successful swap.)
- **Signing scope: both artifacts, inner-first.** The bare `strop.exe` is
  signed (it's the self-update payload, the thing SmartScreen and AV
  heuristics judge at run time, and what a paranoid user inspects), *then*
  the installer is built around the already-signed exe and signed itself
  (it's the thing SmartScreen judges at download time); Inno's `SignTool`
  hook also signs the generated uninstaller. Two signing passes per release
  — the §12 DAG already orders it this way; with SignPath that's ideally
  one signing request covering both artifacts, or two approval clicks.
- ~~**Portable zip stays** for the portable-app crowd~~ — **CUT 2026-07-21
  (Kirill)**: the per-user installer already needs no admin rights, which
  was the portable's whole justification; an extra download row is
  choice-paralysis; and the passive-update portable would rot in the wild.
  The bare exe remains ONLY as the updater payload. The
  `github-win-portable` channel stays in the enum, inert, in case demand
  materializes. (Sol F8's never-self-update rule still governs any
  revival.)
- x86_64 only, as today.

### Runtime assets are part of every artifact (added 2026-07-21)

Three runtime works load from disk by deliberate license posture —
hyphenation dictionaries (LPPL, ATTRIBUTION.txt beside them), the URW
Bookman faces (AGPL-3.0-with-exception, LICENSE beside them), and the
first-party paper tile (no license text of its own to carry) — as loose,
intact, independent files (mere aggregation; never `include_bytes!`). LAW: every install artifact ships this set, and
`script/stage-runtime-assets.sh` is its single source of truth — a missing
source file fails the build, never silently degrades an install. Locations:
`assets/` beside the exe (Windows, Linux tarball),
`/usr/share/strop/assets` (deb/rpm), `Contents/Resources/assets` (mac) —
all on `paths::asset_file`'s search chain. The single-exe update payload
cannot deliver NEW asset files; a release that adds one must accept
graceful degradation for updated-not-reinstalled users or ship a fatter
payload format — deferred (§13).

### Update payload contract (per channel)

What the updater downloads and applies is pinned here, not left to the CI's
imagination (Sol F9): **`github-win` = the signed `strop.exe` itself**
(single file — the whole reason §4 can be simple); **`github-mac` = a
`.tar.gz` of the stapled `Strop.app`** (not the DMG — DMGs are for humans);
all other channels have **no payload** (package managers or nothing).

### Linux: tarball + `.deb` + `.rpm` on the release; stores in §7

`cargo-deb` and `cargo-generate-rpm` (both actively maintained) run in the
existing Linux job and emit proper packages: binary, `.desktop`, hicolor
icons, MIME XML for `application/x-strop`, postinst `update-mime-database`/
`update-desktop-database`. These carry **no auto-update** (no repo behind
them — `apt`/`dnf` only upgrade from a configured repository, and a bare
downloaded package configures none). What they buy instead of updates:
proper desktop integration (association, icons, MIME) and a clean
uninstall — the two things the tarball can't give. Their users get the
same passive About line as tarball users ("0.3.2 is out"), linking the new
package; that's the whole story, stated honestly. The upgrade path for
apt/dnf users who want *real* auto-updates is Flathub (§7) — or, if demand
ever materializes, an apt/dnf **repo hosted on GitHub Pages** (a known
pattern, still infra-free) — declined for now because repo metadata wants
its own GPG signing key, and we are not adding a third key custody duty
for an audience Flathub already serves.
Glibc floor: ubuntu-22.04 (2.35) while the runner lives (deprecation starts
2026-09); `cargo-zigbuild --target x86_64-unknown-linux-gnu.2.28` is the
runner-proof successor **[UNVERIFIED for our gpui/wgpu/ashpd link chain —
needs one experimental CI run]**.

## §3 R3 — Signing: pay Apple, ask SignPath, attest everything

### macOS — do it, $99/yr

Apple Developer Program → Developer ID Application cert → hardened-runtime
`codesign` → `notarytool submit --wait` → `stapler staple`. All of it runs on
the `macos-latest` runner; **no Mac is ever needed** — the cert is created
with an OpenSSL CSR uploaded in the browser portal, and auth uses an App
Store Connect API key (scoped, revocable — Zed's exact pattern; their
workflow is copyable nearly verbatim). Fallback if we ever want to drop the
macOS runner: `rcodesign` signs *and* notarizes from Linux, but its last
release was Nov 2024 — reference, not foundation.

### Windows — unsigned for 0.3.0; Azure walled by Play Integrity; SignPath deferred

Reality check from research: since 2024, **neither OV nor EV certificates
grant SmartScreen reputation** — reputation accrues per-file/publisher with
download volume regardless. So the expensive options buy less than folklore
says. The landscape for us:

- **Azure "Trusted Signing" (now Artifact Signing, $9.99/mo)** is closed to
  EU *individuals* — EU *businesses* only. New fact (2026-07-18): Kirill
  holds a **German business registration with a VAT ID (USt-IdNr)** — a
  registered EU business identity, which is exactly the bucket the FAQ
  admits. Odds are good; the only real test is attempting the identity
  validation (~an hour, first month ~$10, fully reversible) **[EU
  sole-trader validation specifics remain UNVERIFIED until tried]**. If it
  passes: publisher string is Kirill's own registered name, no per-release
  portal clicks, and the identity-bound SmartScreen reputation model —
  which (caveat) broke for everyone in March 2026 when Microsoft rotated
  the issuing CA. Not a silver bullet, but the best-fitting one.
- **SignPath Foundation**: free for qualifying OSS; publisher string reads
  "SignPath Foundation" (not "Kirill Pimenov"); every release needs a manual
  approval click in their portal — which happens to rhyme with our
  human-publishes-the-draft-release ritual. Solo GPL projects qualify but
  approval is discretionary.
- **Certum OSS cert**: cheap, but smartcard/OTP workflows that cannot run
  headless on hosted runners. Not viable.
- **Peers**: Alacritty (wontfix'd signing), Helix, WezTerm ship Windows
  binaries **unsigned**. Only VC-funded Zed signs.

**OUTCOME (2026-07-19, the race was run):** Azure was attempted end to end and
**abandoned** — but *not* on eligibility. The German-VAT-business path was
accepted; the identity validation itself proceeded through billing (three walls
cleared: West Europe was capacity-closed → North Europe; the Azure free
account's $200-credit "Azure Plan" is rejected as "free/trial/sponsored" until
upgraded via the only door that offers it, the `+Add subscription` "please
upgrade first" link; account `stropsigning` then created cleanly). It died at
the **individual Verified-ID step: Microsoft Authenticator demands the Play
Integrity API, which GrapheneOS structurally cannot pass** (a hardened, more
secure OS *punished* by the attestation gate — the whole enshittification in
one image). The block is device-bound, not account-bound: a borrowed stock
phone would clear it in ten minutes, but it isn't worth it — the SmartScreen
reputation Azure would buy already broke in the March-2026 CA rotation.

SignPath was then applied for and **deferred**: Strop clears every hard
criterion (GPL-3.0, public repo, MFA via FIDO, solo dev = signing team) but
stalls on the application's **"Reputation"** field — media/downloads/insights/
community, of which a two-week-old project has none. Revisit after a real
footprint exists (and apply as *"Strop (text editor)"* — the bare word collides
with the dictionary).

**DECISION: Windows 0.3.0 ships UNSIGNED** — the peer floor (Helix, WezTerm,
Alacritty), SmartScreen caveat in the release notes, `attest-build-provenance`
as the open trust anchor (already wired, `release.yml` stage 7). Crucially this
costs no *security*: the §4 updater verifies every update against the binary's
own embedded minisign key, independent of any OS/CA. The gate only shields
first-install SmartScreen friction, which no cert would have removed anyway.
The `release.yml` SignPath steps stay in place, dormant behind
`WINDOWS_SIGNING_ENABLED`, ready for the day the footprint earns the cert.

*(macOS is a separate call — see §2: unlike Windows, an unsigned/un-notarized
`.app` is progressively unrunnable on Sequoia, so Mac is the one platform where
finishing the paid path is worth it. Its enrollment has no Play-Integrity trap —
Apple ID via phone 2FA + web enrolment, no device required.)*

### Both platforms — provenance attestations, immediately

`actions/attest-build-provenance` in release.yml: free, no identity
paperwork, Sigstore-backed SLSA provenance binding every artifact to this
repo + workflow. It's what security-conscious users and packagers actually
check in 2026 (Helix's exact posture). Attestations are audit evidence — the
updater does not consume them, and they do not repair the first-install
trust question (§4). They also answer the YubiKey idea:

**The detached-signature idea is retired.** Nobody verifies detached GPG
signatures; the trust anchor users can't get wrong is the updater's baked-in
minisign key (§4) plus attestations. The YubiKey keeps its existing jobs —
signing tags and publishing releases.

## §4 R4 — The updater: hand-rolled, minisign-signed, boring

### Why not the frameworks

- **Velopack** (the strongest framework candidate): unified installer+
  updater+deltas, drives signing. But (a) its packaging CLI drags a **.NET 8
  SDK** into all three CI legs; (b) its architecture — stub launcher,
  `current/` dir, `Update.exe` — is built for multi-file .NET/Electron
  trees; Strop is **one static binary**, the easy case that needs none of
  it; (c) `VelopackApp::build().run()` must own the head of `main()`,
  colliding with our single-instance rendezvous; (d) most damning: the
  update feed is **not framework-signed** — integrity is checksums in an
  unsigned manifest, authenticity delegated wholly to HTTPS + OS signing,
  and our Windows OS signing may be absent (§3).
- **Sparkle + WinSparkle**: the venerable EdDSA-appcast pattern, but two
  platform libraries, ObjC + C FFI, appcast XML — for functionality that is
  ~600 lines of Rust when the artifact is a single file.
- **cargo-packager/CrabNebula updater**: right security model (Tauri's
  minisign manifest), pure Rust, but brings a bundler we've already decided
  to hand-roll (§2) and no deltas anyway.
- **TUF**: disproportionate, deliberately. TUF's freeze-attack protection
  runs on a *timestamp role* whose key must re-sign expiring metadata
  perpetually — an online key we'd have to park in a GitHub secret, i.e.
  *more* attack surface for a solo project, not less. Its real adopters are
  PyPI/Docker-class registries; essentially no desktop app uses it. The
  "liveness checks" Kirill heard about are exactly this treadmill. We take
  the pragmatic subset: offline signing key, signed manifest with full
  target binding, host-restricted HTTPS, and client-side downgrade refusal.

### The manifest

`latest.json` + `latest.json.minisig`, assets of every release, fetched via
`https://github.com/kirushik/strop/releases/latest/download/latest.json` —
the CDN redirect path, **never** the REST API (60 req/hr per IP, shared
behind NATs). Signed contents (Sol F8 — the signature must bind everything
the client is about to trust):

- `product: "strop"`, `updater_protocol: 1`, `version`, `pub_date`,
  `notes_url` (restricted: client refuses anything but
  `https://github.com/kirushik/strop/…` — a signed URL is a navigation
  capability, so it gets a leash),
- per-target entries keyed by **channel + target triple + artifact kind**
  (`github-win/x86_64-pc-windows-msvc/exe`,
  `github-mac/aarch64-apple-darwin/app-tar`), each `{url, sha256, size}`.

The client requires **exact equality** with its compile-time channel,
triple, kind, and protocol before it downloads a byte. A mac tarball can no
longer be fed to a Windows exe path by a manifest-generation bug — the
signature would be attesting a tuple the client refuses.

Fetch discipline: the manifest and artifact fetches follow redirects only to
an allowlist (github.com + GitHub's CDN hosts); this is **host restriction,
not certificate pinning**, and the doc says so honestly (Sol security note).

*Amended 2026-07-21 (Sol traffic-and-cost round):* transfer is bounded by
**one cumulative byte budget per logical fetch** across the whole redirect
chain (redirect bodies are never read); the artifact budget is the size the
signed manifest declares, not the global ceiling; zero-size targets are
refused; hashing is streaming with a fixed buffer; checks are single-flight
process-wide ("Check now" cannot stack downloads); an intact staged artifact
short-circuits the cycle (a client awaiting relaunch spends zero bytes); and
a **failure memo** remembers the sha256 of a release that failed
verification — it is never fetched again until the published bytes change,
so a broken release costs each client one download total. The release
pipeline enforces the mirror image: the manifest job and `release-sign.sh`
both refuse artifacts outside the clients' (0, 256 MiB] cap and manifests
over 1 MiB, because shipping past the caps would strand every installed
client.

### The key

A managed minisign key *set* (one key at a time in the normal case; two
during a rotation window). Public keys + their key IDs baked into the binary
(`minisign-verify` crate — pure Rust, tiny); unknown key IDs are refused.
*Amended 2026-07-21 (Kirill):* the baking mechanism is `include_str!` of the
repo's committed `minisign.pub` — the same file humans verify against — not
a CI variable. A mis-set variable could silently produce a keyless binary
that can never self-update (the first dry-run did exactly that); a missing
file is a compile error, and key changes are commits, auditable in history.
A rotation bridge is a second key block appended to the file.
Private key lives on Kirill's machine, passphrase-protected, backed up
offline, **never in CI** — CI produces everything except the one signature
(§12), so a compromised CI cannot feed updates to anyone. Routine rotation
(Sol's missed-bridge catch): the manifest carries **multiple signatures**
(`latest.json.minisig`, `.minisig2`) and a client accepts any signature from
its baked key list; a rotation **dual-signs for at least one full minor
series**, so clients that slept through the bridge release still update; the
key list in new binaries only grows until a retired key ages out, and
clients older than the whole dual-signing window are manual-reinstall
(stated, like the other residuals).

*Amended 2026-12-24 (Kirill), the first rotation, to a post-quantum key.*
The successor is an SLH-DSA key (minisign 2), the second block in
`minisign.pub` since v0.4.0. `latest.json.minisig` stays
Ed25519 for as long as 0.3.x is served, because 0.3.x can verify nothing
else; `latest.json.minisig2` carries the
successor. `release-sign.sh` takes both public keys from the tag's own
`minisign.pub` and refuses to upload anything until every signature verifies.

| Release | Signed with | Trusts |
|---|---|---|
| 0.3.x | Ed25519 | Ed25519 |
| 0.4.x | both | either |
| 0.5.0 on | both, until 0.3.x is given up | the successor only |

While a build trusts both, forging the weaker key is enough, so the
protection begins with 0.5.0, not 0.4.0. The step between them is there
because the verifier's SLH-DSA code was two weeks old at the time: if it or
the new key fails, 0.4.x can still update.

**Stated residual risks** (accepted, not hidden — Sol F7 adjudicated): (a)
*key compromise is unrecoverable in-band* — a stolen key can sign an
arbitrarily high version and dual-key rotation cannot revoke it for clients
that already trust it; recovery is a manual reinstall, announced loudly.
The mitigation is custody (offline, passphrase, backup), not machinery — a
signed key-epoch scheme is TUF creep, rejected for the same reasons TUF was.
(b) *Freeze*: an attacker who controls the network path can withhold
updates indefinitely; no expiring metadata means no detection. (c) *First
install*: the initial download (possibly unsigned on Windows) is trusted on
HTTPS + attestations alone; the baked key it carries is only as authentic as
that first fetch. All three are the honest price of "no infrastructure."
Client also persists the highest version it has ever *seen* and refuses
manifests below it (narrows replay; a user who intentionally reinstalls old
wipes state and that's fine).

### Staging (crash-consistent, Sol F12)

Two phases with different ownership (Sol N2 — the first revision's lock rule
contradicted itself). **Download phase, no lock**: fetch and verify into a
**uniquely-named temp dir owned by that check alone** (pid+random suffix), so
concurrent checkers cannot touch each other's bytes. **Publication phase,
under the update lock, briefly**: reconcile against the current manifest,
atomically promote the verified temp dir to `data_dir/updates/stage-<version>/`
+ its `ready` marker naming the exact artifact hash, and garbage-collect
every other stage and orphaned temp dir. All `ready`-marker writes, stage
promotion, GC, and apply happen under the lock; no network I/O ever does.
Partial downloads are invisible by construction; **a stage without its
matching `ready` marker does not exist** as far as apply is concerned;
marker/payload disagreement = delete the stage; one stage at a time,
size-capped; GC distinguishes live owned temp dirs (pid alive) from
orphans.

### The update lock (Sol F1 — the finding that reshaped this section)

Our single-instance rendezvous is **per-document** (`single_instance.rs`
keys the socket on the canonical file path), so it provides *zero* mutual
exclusion for an installation-wide binary swap — two launches for two
different documents happily run concurrently. Therefore: an **installation
update lock** (`data_dir/updates/lock`, OS advisory file lock, held only
during apply — never during download). Every mutation of stage / current /
previous state happens under it. A launch that finds the lock held skips
apply and runs the current binary — never waits, never races.

### Apply — strictly before rendezvous

Apply runs at process start, **before document resolution and before any
socket is claimed**. The swapping process holds no single-instance state at
all, so there is no handoff to get wrong — this ordering exists because the
Windows guard's named-pipe release is asynchronous (`single_instance.rs`
documents the up-to-a-second lag), which is exactly why apply-on-quit was
rejected: a quit-time swap + immediate relaunch would rendezvous against
the dying listener and exit as "already open" (Sol F2). Sequence:

1. Take the update lock (non-blocking; on failure, launch normally).
2. Re-verify the staged artifact against its `ready` marker.
3. Swap (per-OS below), journal each phase durably.
4. Release lock, spawn the new binary with original argv, exit. The child
   performs document rendezvous exactly like any fresh launch.

- **Windows**: `self-replace` crate (the rename dance a running exe needs);
  old exe kept as `strop-prev.exe`; ARP `DisplayVersion` rewritten. Other
  running instances keep executing their old image (Windows keeps the
  renamed file's image alive) and pick the new binary up at their next
  launch.
- **macOS** (Sol F3/N1 — "atomic rename" was a fiction, and a naive
  two-rename journal has a crash window where `Strop.app` *doesn't exist*
  and the recovery code lives inside the missing bundle): the staged `.app`
  is first **copied to a sibling temp dir on the destination volume**
  (`Strop.app.staged` next to `Strop.app` — same filesystem, no EXDEV) and
  re-verified there. The swap itself is **`renamex_np(RENAME_SWAP)`** — the
  atomic directory-entry *exchange* APFS provides and Sparkle relies on:
  one syscall, after which `Strop.app` is the new version and `.staged`
  holds the old bundle. **A valid `Strop.app` exists at every durable
  boundary**; there is no state in which the Dock icon points at nothing.
  Then journal, rename old aside as `Strop.app.previous`, journal `done`.
  Recovery at launch only ever relabels leftovers (`.staged` present +
  journal pre-swap → discard by re-verification; post-swap → finish the
  aside rename). Exchanging the bundle out from under the running process
  is safe (the image is inode-backed). If `renamex_np` fails (non-APFS
  volume): no clever fallback — calm About line, manual update, done. If
  `/Applications` isn't writable (IT-managed Macs): same — no elevation
  attempt. The bundle CI ships is already signed+notarized+stapled, so the
  swapped-in app verifies offline; our process sets no quarantine flags on
  files it writes.
- Any verification or permission failure: run the current binary, one About
  line, delete the stage. Never block launch.

### Rollback — an honest inverse (Sol F4)

`strop --rollback` re-instates the kept previous binary. But a binary
rollback is a *lie* if the new version has already migrated documents the
old one now refuses (`store.rs` refuse-newer is a hard wall, correctly).
The contract that keeps the inverse honest:

1. **Schema version never changes on a patch release.** Auto-updates within
   a minor series (0.3.0 → 0.3.4) are therefore *always* rollback-safe.
   This is a law for release planning, recorded here.
2. Crossing a schema-bumping release, rollback pairs with **document
   restore**: the migration ledger (§6) maps every migrated file to its
   pristine backup, and About's migration view offers per-document restore.
   `--rollback` across a schema bump says so instead of pretending.

### Channel gating & config

Build-time `option_env!("STROP_DIST_CHANNEL")` bakes `github-win` /
`github-mac` / `github-win-portable` / `github-linux` / `flathub` / `deb` /
… into the binary. Self-update activates **only** for `github-win` /
`github-mac`. Linux and portable builds never self-modify — package
managers own the former; the latter gets a passive "0.3.2 is out" line in
About. Unset channel (a local `cargo build`) = updater fully inert.
Config: `[update] check = true|false`. `false` kills even the check — the
GitHub fetch is the only network call this app ever makes, and it's
disable-able; worth a proud sentence in the README.

### Tests are not optional

Zed shipped a post-mortem where a settings-parse regression silently
disabled auto-update for two releases. We test: manifest parse (absent/
garbage config included), target-tuple mismatch refusal, downgrade and
unknown-key refusal, staged-swap fault injection at every journal phase
(kill, restart, assert the recovery table), **concurrent launches during a
staged update** (two documents, both racing the lock — Sol F1's scenario),
and a rig scenario running old binary → stage → relaunch → assert swap,
plus real-Windows CI coverage for the pipe/self-replace path.

## §5 R5 — Update UX: silence, with one honest window

Kirill's instinct ("silent 'we will update on next launch', interactive
checker in About") survives research contact almost unmodified — it is
Obsidian's model, and the HCI literature (NN/g on system-initiated
interruptions; the 2009 Chrome silent-update study; 2024 survey: 30% of
users know what an update changed) supports both halves: don't interrupt,
*and* don't be unaccountable. So:

- **Mid-session**: nothing. Ever.
- **About** is the updater's single surface: current version + channel,
  "checked 2 h ago", "0.3.1 downloaded — next launch gets it", a manual
  check button, a link to what changed. All states, one calm place
  (P10: the control is the indicator).
- **After an update**: no popup, no auto-opened changelog. About holds an
  "updated 0.3.0 → 0.3.1 · what changed" line for the first session.
  Anything richer (a "what's new" page in-app, feature opt-in tours) goes to
  the system-voice/chrome backlog where Kirill already parked its siblings.
- **Never nag on failure** either: a broken update is an About line
  ("couldn't apply 0.3.1 — kept 0.3.0"), not a dialog.

## §6 R6 — The draft is sacred: format compatibility as a tested contract

`store.rs` already has the right bones: `SCHEMA_VERSION_KEY`, refuse-newer
with a clear message, a migration `match`. What 0.3.0 adds:

1. **Backup at open, not at save** (Sol F5 — the first draft's
   backup-on-first-save was a hole: `Store::open` already performs open-time
   transformations, so by save time the pristine bytes are gone from
   memory). The contract: when opening a file whose schema < current, the
   **exact bytes just read** are written to
   `data_dir/migration-backups/<full-blake3>.strop` (full hash — no prefix
   collisions), fsynced, and recorded in a ledger line (`when, source path,
   source schema, hash`) **before any migrated save can be prepared** — and
   the ledger commit is itself a crash-consistent transaction (Sol N3):
   append + fsync the ledger *and* fsync its parent directory before the
   save-block clears, so no crash can leave a migrated document without its
   About mapping. Fault-injection tests sit between every backup / ledger /
   save boundary. The bytes are in hand at open by definition. If the backup
   or ledger write fails, the document opens normally but **saving is
   refused** (with the reason) until both land — the pristine original on
   disk stays the backup of record.

   **The backup-visibility law (decided 2026-07-18):** *safety copies are
   the tool's memory, not the writer's clutter — invisible while everything
   works, loud the moment danger strikes.* No sibling files, ever: backups
   live in `data_dir`, indexed by the ledger, surfaced by name (never by
   hash) in About's backups view — and when something actually goes wrong
   (a failed migration, a rollback crossing a schema bump, refuse-newer on
   a file the ledger knows), the error itself points at the exact backup
   for that document. This law also **retires the visible
   `*.pre-compact.bak` sibling** that compaction drops next to the draft
   today (`store.rs` `sidecar_path`): compaction backups move into the same
   data_dir + ledger regime in Phase B. One regime, one view, no clutter. Idempotent by hash; kept forever (they're small;
   asset-GC does not apply). About gains a migration view: per-document
   restore (the F4 pairing), not filesystem archaeology.
2. **A corpus, in CI — asserting semantics, not prose** (Sol F6: a
   text-only round-trip would pass while silently dropping checkpoints,
   anchors, or provenance). `tests/corpus/` holds real `.strop` files
   frozen at each released minor. For each fixture, CI asserts a **semantic
   projection covering every durable subsystem**: text + formatting spans +
   block kinds, notes with anchor positions, checkpoint list *and* a
   materialized checkpoint state, journal, graveyard, asset references,
   provenance — then performs a deterministic post-migration edit, saves,
   reopens, and asserts again (CRDT snapshots are not byte-comparable;
   editability after migration is part of the contract).
3. **Fixtures are frozen before the tag** (Sol F10): the corpus file for
   release N is generated from N's release candidate and merged *before*
   `vN` is tagged, so the tag's own CI runs it. A fixture added after
   tagging protects nobody. The ritual (§12) verifies presence, never
   creates.
4. **Refuse-newer stays a hard wall** — a 0.3.0 binary must *never*
   half-open a 0.4.0 file. (The first draft floated a `min_supported_schema`
   lever in the manifest — cut: no client can inventory every document a
   user might open later, so gating updates on it is theater. Sol,
   concurring.)
5. Migration itself is atomic (temp file + rename), which the save path
   already guarantees.

## §7 R7 — Linux channels: Flathub-first; OBS is a hobby, not a duty

The ex-SUSE heart will not love this section. Findings, then the sting:

- **Flathub is the primary channel.** It's the one Linux channel with true
  install-once-stays-fresh for GUI-store users, and its maintenance cost is
  near zero: the external-data-checker bot PRs each new GitHub release into
  the manifest (tag → bot PR → merge → published). Two tricks make it cheap
  for us specifically: (a) **repackage our release tarball** instead of
  building Rust in the sandbox — Zed's community manifest does exactly this,
  Flathub permits it for upstream-verified apps, and it sidesteps the whole
  flatpak-cargo-generator-vs-git-fork-dependency fight; (b) because Strop
  already speaks ashpd/portals, we can ship **portal-only — no
  `--filesystem=home`** — a *cleaner sandbox than Zed itself* (they need
  `--filesystem=home` + a sandbox-escape wrapper). Sharp edge to design
  around: the document portal grants access by handle, so **recent files
  must persist document-portal paths, not host paths**, in the Flatpak
  build — this touches the recents/visits code and wants its own small
  round. GPU: `--device=dri` on the 25.08 runtime; NVIDIA-proprietary is the
  known fragile row (same risk Zed carries).
- **AUR**: publish a source PKGBUILD (Arch allows our git-pinned fork
  directly); a `-bin` variant is optional polish. Low effort, self-selecting
  audience.
- **Nix**: shipped in 0.4.0. The in-repo `flake.nix` builds Strop from
  source, stamped `nix`: passive in About, like deb and rpm. Installs follow
  the `stable` branch, which the ritual moves to each published release
  (§12.5), because a flake pinned to a tag would never see the next one.
  `nix.yml` builds the package whenever something it depends on changes. Let
  the community carry it into nixpkgs; since gpui comes from crates.io, no
  git dependency stands in the way any more.
- **Snap: skip.** Structural, not aesthetic: the mesa-2404 content-snap can
  skew against host drivers (a Vulkan crash axis we'd own), updates are
  forced on users (anti-P1), `removable-media` isn't auto-connected (a
  writer's USB stick doesn't open), and the portal-cgroup misdetection we
  personally debugged is a live, unfixed failure mode of snap confinement.
- **OBS**: honest assessment — it duplicates Flathub's reach at a
  multiple of its maintenance cost: `.spec` + `debian/` in parallel, a
  cargo-vendor service whose `--locked`-fidelity against our git-pinned
  fork is exactly the kind of thing that breaks quietly **[UNVERIFIED —
  needs an experimental run]**, and an ABI matrix (wayland/vulkan/
  fontconfig across distro versions) that Flatpak exists to abolish. If it
  happens, it happens as nostalgia on a rainy weekend, not as release
  infrastructure. **DECIDED (Kirill, 2026-07-18): skipped for now** — with
  the amendment that if it's ever revived, it repackages the **prebuilt
  release binary** (mirroring the Flathub trick), which deletes the
  cargo-vendor objection entirely and leaves only the spec/dsc + ABI-matrix
  cost. Recorded so the future rainy weekend starts from the right plan.
- **Debian/Fedora official: don't attempt** (git-forked gpui is
  policy-impossible in Debian, painful in Fedora; even Zed doesn't try).
- **AppImage: later, if asked.** Viable but carries the
  exclude-host-graphics-libs tax (libvulkan/libwayland/libstdc++ bundling is
  the canonical Vulkan-AppImage failure) and no one recommends it as primary
  in 2026.

## §8 R8 — About: the app's colophon

A second fixed-size gpui window (the keymap window is the pattern). Strop is
a book-shaped tool; its About is a **colophon**, not a corporate box:

- Wordmark + icon, version, commit, channel, build date.
- The GPL notice trio (copyright, no-warranty, "free software — you may
  redistribute under GPL-3.0-or-later"), link to COPYING and the repo. The
  GUI About box is the GPL's own suggested vehicle for this.
- **Third-party licenses**: `cargo-about` (Zed uses it; actively maintained)
  generates the full attribution document; the generated file is committed,
  embedded via `include_str!`, and opened as a plain scrollable text view
  in-app. The `deny` CI job regenerates it and diffs, so the embedded list
  cannot drift from Cargo.lock. That check was promised here from the start
  and only written on 2026-07-29 — in the interval the file went stale all
  the way back to 0.2.0 and no one noticed, which is the argument for it.
  cargo-about is pinned to an exact version in the workflow because the diff
  is byte-for-byte; bump and regenerate in one commit.
- The updater's one surface (§5) and the migration-backups view (§6).
- Typeset as an actual colophon — "Set in URW Bookman" and friends. That
  line *is* the easter egg's front door; the egg itself (this is that kind
  of project) should be small, writerly, and designed in its own moment —
  one candidate to beat: the version string, clicked seven times, hones —
  the About border acquiring a razor's polished edge, GPU shader and all.
  Parked in the chrome backlog; reserved here so About's layout leaves it
  room.

## §9 R9 — The mark

Strop already owns a designed icon language (ten bespoke SVGs, two
families, documented in `iconography.md`). The mark should be **grown from
that garden, not commissioned around it**: a strop — the leather band that
keeps an edge keen — reduced to a single bold silhouette, drawn in the same
stroke/corner grammar, validated at 16/32/256/1024 px. Process: SVG
candidates iterated in-repo against the visual rig, Kirill as art director.

Honesty clause: AI-drafted artwork is (per the US Copyright Office's 2025
report) not copyrightable as such — thin protection for the mark itself.
For a GPL project this is mostly moot (the mark can still be
trademark-registered if that ever matters, and nothing else in the project
leans on artwork copyright), but if a legally-ownable mark matters, a human
commission ($300–1000, Dribbble/Fiverr tier) is the alternative.
**DECIDED (Kirill, 2026-07-18):** an AI-drafted SVG round now, framed as
**calibration** — it fixes the brief, ships as icon v1, and stays cheap to
replace when a designer falls in love with the project and draws a better
one. The pipeline (below) doesn't care whose SVG it eats.

Pipeline (pure Rust, an xtask): master SVG → `resvg` rasterize → `ico` +
`icns` crates + hicolor PNG set + scalable SVG; `.ico` embedded in the exe
via `embed-resource`; icns into the bundle; hicolor + `.desktop` +
metainfo into deb/rpm/Flatpak.

## §10 R10 — Platform citizenship (mostly Phase D)

- **Now (free or forced):** Wayland `app_id` == `.desktop` basename == the
  §1 identity (this alone gets single-icon multi-window grouping on
  GNOME/KDE — `StartupWMClass` is X11-only and ignored on Wayland); verify
  our fork carries Zed's fix for `app_id` being sent late on first commit
  (upstream PR #55583) **[VERIFIED 2026-07-23, Flathub round: the fork's
  `gpui_linux` wayland window sets the toplevel `app_id` from
  `WindowOptions` during creation, before the initial commit, and Strop
  passes it in options for both window kinds]**; file
  associations ride the installers (§2).
- **Phase D:** Windows `SetCurrentProcessExplicitAppUserModelID` + the same
  AUMID stamped on the Start-menu shortcut, `SHAddToRecentDocs` per
  open/save (JumpList recents for ~free once the ProgId exists); macOS
  `NSDocumentController.noteNewRecentDocumentURL` (feeds Open Recent *and*
  the Dock menu, no NSDocument adoption needed — objc2 FFI); Linux
  `.desktop` `Actions=NewWindow;`, recents via `recently-used.xbel`.
- **Declined:** Unity LauncherEntry badges/progress (a writing tool with a
  dock badge is the tool wanting something); MSIX-gated Windows
  share-targets/widgets (needs package identity we don't carry); macOS App
  Intents (needs a Swift shim; revisit only if Shortcuts users ask).
- Single-instance stays on the socket rendezvous (portable, proven); D-Bus
  activation (`org.freedesktop.Application`) is a possible later refinement
  for GNOME/KDE open-file routing, not a correctness need.

## §11 The phases, reordered

Kirill's phase sketch had installer-and-artifact questions (his Phase 3) after
updater questions (his Phases 1–2). The dependency runs the other way: **the
updater updates an installed thing**, so the artifact/identity/installer layer
is the floor. Also his Phase 0 hunch was right — and bigger than sketched,
because the icon and the `.app` bundle both live there too.

**Phase A — Become an app** *(0.3.0 blockers)*
Identity (§1), including the storage-identity call. Icon v1 (§9). macOS
bundle+DMG, signed+notarized (§2/§3). Windows Inno installer + portable zip;
SignPath application submitted (§2/§3). deb+rpm. About window incl. licenses
+ GPL notices (§8). Provenance attestations. release.yml grows the
bundling/signing legs and the manifest job (§12). Corpus seeded per §6.

**Phase B — Self-updating** *(also 0.3.0 — the promoted binary must already
know how to leave)*
Manifest + minisign keypair + the local sign-and-verify script (§12).
`strop-update` module: check / stage / update-lock / journaled swap /
recovery table / rollback. Channel gating + `[update]` config. The §4 test
battery — fault injection and the concurrent-launch race included.

**Phase C — Meet the package managers** *(0.3.x fast-follows, independent)*
Flathub (manifest repo, portal-only, x-checker bot, verified badge) —
including the portal-persistent recents fix. AUR PKGBUILD. `flake.nix`
(shipped in 0.4.0).
OBS iff Kirill overrules §7. AppImage iff users ask.

**Phase D — Citizenship & chrome** *(backlog, with the other design-heavy
chrome)*
Recents/JumpLists/Dock menu (§10). D-Bus activation. "What's new" surface.
The easter egg (§8). Any staged-rollout ambitions (which would need the
infra we're refusing — so, likely never).

## §12 The release pipeline and the ritual (once A+B land)

**The DAG, fixed here so CI can't improvise it** (Sol F9 — hashes must be
taken from *final* bytes, and every ordering below exists because some step
mutates the artifact): per platform — build with channel baked → sign the
inner executable (SignPath / codesign) → construct bundle / installer /
archives → notarize + staple (macOS) → the resulting files are the
**immutable final payloads** → upload as draft assets → a final CI job
downloads the draft assets back, computes hashes, and generates
`latest.json` with deterministic URLs (`releases/download/vX.Y.Z/<name>` —
constructible before publish; the `latest/` redirect only has to work
*after* publish, which is when clients look) → attestations over the same
final assets.

**The ritual:**

1. Freeze the corpus fixture for this release and merge it (§6.3). Tag
   `vX.Y.Z` (signed, as ever). CI runs the DAG; draft release assembled;
   the tag's CI ran the full corpus by construction.
2. Kirill runs the **local verifier script** (part of Phase B, not a
   by-hand checklist — Sol's ritual notes, all of them, land here): it
   downloads every draft asset via authenticated `gh`, recomputes hashes
   and sizes *from those downloaded bytes* (independent of CI's claims),
   checks staple/signature validity where applicable, regenerates
   `latest.json` and diffs it against CI's, then displays version, tag
   commit, channels, triples, artifact names, and hashes for explicit
   confirmation — and only then signs those exact bytes with minisign and
   uploads the `.minisig`. It refuses to leave a state where manifest and
   signature could diverge.
3. The same script gates **publish**: it re-checks that `latest.json` +
   `.minisig` are present, valid, and reference every required asset (and
   no stray), then publishes the release. Abort paths are first-class:
   wrong signature / missing asset / notarization stuck / SignPath approval
   pending each leave the draft intact with a named next step — a draft is
   always safe to delete and re-cut.
4. **Withdrawal policy**: a bad release is never unpublished into a hole —
   it is *superseded* by publishing a fixed higher version (clients only
   move forward; §4's monotonicity makes yanking-by-deletion useless
   anyway). Note in the release log; the key fingerprint and signing-tool
   version ride every log entry.
5. Post-publish, the *separate* non-integrity checklist: move `stable`, the
   branch NixOS installs follow, to the release —
   `git push origin 'vX.Y.Z^{commit}:refs/heads/stable'`, always a
   fast-forward, never forced, and never before publishing; bring the
   README's "Where it's at" up to date; merge the Flathub
   bot's PR when it arrives (until the app is ON Flathub, the first
   submission is manual — `script/flathub-pin.sh` + the checklist in
   `packaging/flatpak/README.md`); `script/flathub-pin.sh X.Y.Z` keeps the
   in-repo manifest copy honest; AUR bump if no community maintainer beat
   us. Built 2026-07-23: the linux job ships a `flathub`-channel tarball
   (bin/ + share/ = the `/app` prefix), preflight refuses a tag whose
   version is absent from the metainfo `<releases>`, and the manifest's
   x-checker-data watches `releases/latest` — which never sees drafts, so
   the bot cannot get ahead of this ritual.
6. Fleet behavior: from 0.3.0 on, next-launch updates within ~a day of
   publish. (There is no fleet before 0.3.0 — it is the first
   self-updating release.)

### Pre-tag evidence bundle (added 2026-07-21, Sol robustness round)

Before pushing any release tag, record in the release log: the exact SHA
and its green `ci-success` check; the workspace Cargo version (must equal
the tag, CI preflights it but the human checks first); the minisign key
fingerprint; the pinned action SHAs in force; and the expected asset
inventory. The tag itself is protected (`v*` requires the owner) and
releases are **serialized** — one tag, one workflow attempt, one signer at
a time; never process two version tags concurrently.

### Recovery cards (added 2026-07-21 — what to do when phase N dies)

- **Platform build fails** → fix on a branch, merge, delete the draft if
  one was created, re-run by re-pushing the tag only if the tag still
  points at the released SHA; otherwise re-cut a higher version. Never
  build a release from a moved tag. *Draft-only carve-out (invoked for
  v0.3.0's first cut, 2026-07-22):* while nothing has been signed or
  published — the release still a draft, `release-sign.sh` never run —
  the version number is not yet spent. Delete the draft AND the tag,
  land the fix, and re-cut the same version at the new commit. That is
  not a moved tag; it is an unreleased one. The carve-out closes the
  moment a signature is uploaded or the release goes public: from then
  on, higher version only.
- **Notarization times out / runner killed** → Apple keeps processing the
  submission. Re-running the mac job uploads an identical bundle and gets
  a fresh submission; that wastes a slot but is safe. Check
  `notarytool history` (submission id is in the job log) before assuming
  failure. Status `Invalid` → read the notary log printed by the job; fix;
  re-cut.
- **Draft creation fails after builds** → artifacts are still in the run;
  re-run the draft job alone. A duplicate draft for the same tag must be
  deleted before retrying (two drafts on one tag confuse `gh release`).
- **Manifest job fails before upload** → re-run it; hashing is
  deterministic over immutable draft bytes and `pub_date` derives from the
  tag commit, so a re-run is byte-identical.
- **Attestation fails after `latest.json` uploaded** → re-run the manifest
  job; the upload is `--clobber` and byte-identical, attestation retries.
- **`release-sign.sh` refuses** (inventory, hash, attestation, or TOCTOU
  drift) → payloads are untouched; the error names the next step and says
  honestly whether this run already uploaded signature assets (a failure
  after the first upload leaves them on the draft; a rerun re-verifies
  them against the byte-identical manifest). A draft is always safe to
  delete and re-cut.
- **Publish succeeded but something is wrong** → never delete or
  un-publish; supersede with a fixed higher version (§12.4). The canary
  in the sign script is the last pre-announcement check.

### The rehearsal series (added 2026-07-21; reshaped 2026-07-22)

Before the first real tag of a release generation, walk the ENTIRE
pipeline — preflight, draft, manifest, attestation, local sign — stopping
before publish. *Not* with an `-rc.N` pre-release tag (assembly review
2026-07-22: preflight's strict stable-semver gate rejects it, and
cargo-deb's `-`→`~` translation would split the artifact naming across
the signer's exact inventory). Instead: the disposable **`v0.0.N`
series** — on a throwaway branch, bump the workspace version to `0.0.N`,
push the matching tag. Strict semver, exact version match, consistent
naming through every packager, and `0.0.N` sorts below every real
release forever, so even a mistaken publish could not move a fleet.
The signing leg is one command: `script/release-sign.sh --sign-only` —
with no version argument it resolves the CURRENT draft (which is never a
guess: releases are serialized, so exactly one draft may exist; zero or
several is a hard error naming them), runs the full verification
gauntlet, signs, uploads, re-verifies, and stops with the draft
unpublished. Delete the draft, the tag, and the branch afterwards; `N`
only ever increments. 0.3.0's rehearsal doubles as the first live test
of the tag path, which has otherwise never executed.

## §13 Open questions & unverified flags

**Decided 2026-07-18 (all five):** §1 identity = `cc.pimenov.strop`; §3
signing = try Azure (German VAT-registered business) with SignPath applied
in parallel; §6 backups = hidden data_dir + About, one regime including
compaction's former sidecar `.bak`s ("invisible until danger, then loud");
§7 OBS skipped (revival plan: repackage prebuilt); §9 mark = AI calibration
round now, designer later if love strikes.

**Recorded debt (2026-07-22, assembly review):** the runtime-asset set is
enumerated in four places (stage-runtime-assets.sh, deb metadata, rpm
metadata, strop.iss); the CI count-assertion on the deb catches drift of
the script-vs-metadata class, but true single-source generation of all
four inventories is future work. The notarization submission-ID
resume machinery and the updater's end-to-end failure-memo test seam
remain open from the robustness round.

**To verify by doing (each is one small experiment):** cargo-zigbuild vs our
link chain (§2); EU sole-trader eligibility for Azure signing, only if the
toiminimi path ever activates (§3); OBS cargo-vendor fidelity, only if §7 is
overruled; fork's Wayland `app_id`-timing fix (§10).

## §14 Review ledger

- **2026-07-18, Sol (GPT-5.6), read-only adversarial review**: 4 blockers,
  7 majors, 1 minor. Accepted with design changes: F1 update lock (the
  per-document socket provides no installation-wide exclusion), F2
  apply-before-rendezvous ordering (async pipe release), F3 macOS journaled
  state machine replacing "atomic rename", F4 rollback/schema contract
  (patch releases never bump schema; ledger-backed document restore), F5
  backup-at-open (save-time backup captured post-migration bytes), F6
  semantic-projection corpus, F8 manifest target binding + portable-never-
  updates + bootstrap honesty, F9 release DAG + final-bytes hashing, F10
  corpus-before-tag, F11 storage-identity surfacing (which un-earthed
  cc.pimenov.strop as an identity candidate), F12 staging protocol.
  Attenuated: F7 — key IDs + custody + stated residual instead of a signed
  key-epoch scheme (TUF creep). Cut on Sol's concurrence: the
  `min_supported_schema` manifest lever (uninventoriable, therefore
  theater).
- **2026-07-18, Sol, concurrence round on the revision**: overall *dissent*
  with three findings, all folded in: N1 (blocker) — the two-rename macOS
  journal could crash into a state with no `Strop.app` and the recovery
  code inside the missing bundle → replaced with `renamex_np(RENAME_SWAP)`
  atomic exchange (Sparkle's approach; a valid bundle exists at every
  durable boundary, no helper binary needed); N2 — the lock/staging rules
  contradicted each other → split into lock-free download-to-owned-temp +
  brief-lock publication/GC/apply; N3 — ledger durability now a
  crash-consistent transaction (fsync file + parent dir before the
  save-block clears). Plus the missed-bridge rotation hole → multi-signature
  manifests, dual-signing for a full minor series. Sol *concurred* with both
  CEO overrules (F7 attenuation, `min_supported_schema` cut).
- **2026-07-18, Sol, final ack round**: overall **concur** — "I would now
  build this as specified." N1/N3 resolve outright; N2 and rotation resolve
  with two editorial notes, both folded (stage-requires-marker made
  explicit + live-temp-dir GC rule; "one keypair" → "managed key set").
  Design review CLOSED; implementation may reference this doc as the
  agreed spec.
- **2026-07-21, Kirill, post-keygen amendment**: runtime trust anchor moved
  from the `STROP_UPDATE_PUBKEYS` build variable to the committed
  `minisign.pub` (see §4 "The key") after the first CI dry-run built
  keyless binaries with nobody noticing — fewer moving parts, fail-closed
  at compile time, key history in git.
- **2026-07-21, Sol, pre-merge review rounds**: round 1 — four findings
  (0.2.0 version identity, Windows ResumeSwap recovery destroying the
  rollback binary, ledger torn-tail concatenation, silent notarization
  skip), all confirmed and fixed. Round 2 (traffic-and-cost lens, after the
  operator's $30k CDN-bill scar) — per-hop budget reset, declared-size
  ignored, unbounded "Check now" concurrency, non-streaming hashing; fixed
  per the §4 traffic amendment above, plus a finding Sol missed: a staged
  client re-downloaded the full artifact every cycle until relaunch.
- **2026-07-21, Sol (high effort), release-robustness round** after the
  first two rehearsal runs each failed on something only a live run could
  catch (phantom packager pins, OpenSSL-3 .p12, bare-directory deb asset,
  notarytool's buffered silence). Two blockers: no package shipped the
  disk-loaded runtime assets (→ the §2 law above + the staging script);
  tag runs could silently ship unsigned mac builds (→ fail-closed tag
  guard). Eight majors adopted: tag/Cargo version preflight, CI-success
  gate on the tagged SHA, manifest idempotency + deterministic pub_date,
  release-sign.sh inventory/attestation/TOCTOU/canary hardening,
  notarization submission-id capture, action SHA-pinning, explicit
  `--latest`, `%f` desktop fix. Process adoptions: pre-tag evidence
  bundle, serialized releases + protected tags, recovery cards, the rc
  rehearsal (all §12). Same round, Kirill: portable zip cut.
