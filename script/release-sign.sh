#!/usr/bin/env bash
set -euo pipefail

# Before any upload this run has mutated nothing; after the first signature
# upload "draft unchanged" would be a lie (assembly review 2026-07-22).
mutated=0
die() {
  if (( mutated )); then
    echo "release-sign: $*; payloads are unchanged, but signature assets uploaded by this run remain on the draft and will be re-verified on rerun. Next step: fix and rerun." >&2
  else
    echo "release-sign: $*; draft unchanged. Next step: fix and rerun." >&2
  fi
  exit 1
}
published_die() {
  echo "release-sign: $*; the release is already published and cannot be rolled back. Its files cannot be changed or replaced either. Next step: look at the release page, and if it is really broken cut a higher version; do not delete the published release." >&2
  exit 1
}
need() { command -v "$1" >/dev/null 2>&1 || die "required tool '$1' is missing"; }
for tool in gh jq sha256sum stat minisign git mktemp curl cmp awk; do need "$tool"; done
# Not just any gh: distro builds can predate `gh attestation`, and the
# first versions that had it lacked the flag the commit check needs.
# Discover the gap here, before any verification starts, not five gates in
# as "provenance verification failed".
[[ $(gh attestation verify --help 2>&1) == *--source-digest* ]] \
  || die "this gh ($(gh --version | awk 'NR==1')) lacks 'gh attestation verify --source-digest' — install a current build from https://cli.github.com"
repo=kirushik/strop

# usage: release-sign.sh [VERSION] [--sign-only]
#   VERSION omitted → the CURRENT draft is used, and "current" is never a
#   guess: §12 serializes releases (one tag, one signer at a time), so
#   EXACTLY ONE draft may exist. Zero or several → die, listing them.
#   --sign-only → verify + sign + upload + re-verify the signature, then
#   STOP with the draft unpublished (the v0.0.N rehearsal's mode).
version=
sign_only=0
for arg in "$@"; do
  case $arg in
    --sign-only) sign_only=1 ;;
    -*) die "unknown flag $arg (usage: $0 [VERSION] [--sign-only])" ;;
    *) [[ -z $version ]] || die "usage: $0 [VERSION] [--sign-only]"; version=$arg ;;
  esac
done
if [[ -z $version ]]; then
  drafts=$(gh release list --repo "$repo" --json tagName,isDraft \
    --jq '[.[] | select(.isDraft)] | map(.tagName) | join(" ")')
  read -r -a draft_tags <<<"$drafts"
  (( ${#draft_tags[@]} == 1 )) \
    || die "expected exactly one draft release, found ${#draft_tags[@]}${drafts:+ ($drafts)} — name the VERSION explicitly"
  version=${draft_tags[0]#v}
  echo "release-sign: current draft is ${draft_tags[0]}"
fi
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.-]+)?$ ]] || die "VERSION is not a release version"
tag="v$version"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Which keys sign is read from the minisign.pub the tag was built with, so
# it is exactly what the released binaries trust. The kinds never share a
# file name: latest.json.minisig is always Ed25519, the only kind 0.3.x can
# read, and latest.json.minisig2 the post-quantum successor, wanted as soon
# as minisign.pub has one. Neither key is left to minisign's own default,
# which since 2.0 prefers the post-quantum key whenever both exist.
tag_commit=$(git rev-parse --verify --quiet "$tag^{commit}") \
  || die "no tag $tag here — fetch it first (git fetch --tags)"
# A tag cut again since this clone fetched it would otherwise pass every
# check below, for as long as the draft still holds the old build.
github_commit=$(gh api "repos/$repo/commits/refs/tags/$tag" --jq .sha) \
  || die "could not read $tag on GitHub"
[[ $github_commit == "$tag_commit" ]] \
  || die "$tag is $tag_commit here but $github_commit on GitHub (git fetch --tags --force updates it)"
# Trimmed, because the updater trims these lines too.
git show "$tag_commit:minisign.pub" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//' > "$work/minisign.pub" \
  || die "cannot read minisign.pub at $tag"
pick_key() { # NAME PATTERN: the key block of that kind, as a file of its own
  local -a found
  mapfile -t found < <(grep -E "$2" "$work/minisign.pub")
  (( ${#found[@]} <= 1 )) || die "minisign.pub at $tag has ${#found[@]} $1 keys; expected one"
  (( ${#found[@]} == 0 )) \
    || printf 'untrusted comment: %s\n%s\n' "$1" "${found[0]}" > "$work/$1.pub"
}
pick_key ed25519 '^RW'
pick_key slh-dsa '^U0[w-z]'
key_dir=${MINISIGN_CONFIG_DIR:-$HOME/.minisign}
# What the binaries trust always wins; the variable only stands in for a key
# that minisign.pub no longer has.
if [[ -f $work/ed25519.pub ]]; then
  MINISIGN_PUBKEY=$work/ed25519.pub
fi
MINISIGN_PUBKEY=${MINISIGN_PUBKEY:-$work/ed25519.pub}
MINISIGN_KEY=${MINISIGN_KEY:-$key_dir/minisign.key}
[[ -f $MINISIGN_PUBKEY ]] \
  || die "no Ed25519 public key: 0.3.x clients need one; set MINISIGN_PUBKEY if minisign.pub has retired it"
[[ -f $MINISIGN_KEY ]] || die "secret key $MINISIGN_KEY is missing (set MINISIGN_KEY)"
signatures=(latest.json.minisig)
if [[ -f $work/slh-dsa.pub ]]; then
  MINISIGN_SECOND_PUBKEY=$work/slh-dsa.pub
  MINISIGN_SECOND_KEY=${MINISIGN_SECOND_KEY:-$key_dir/minisign2.key}
  [[ -f $MINISIGN_SECOND_KEY ]] \
    || die "minisign.pub has a post-quantum key, but its secret key $MINISIGN_SECOND_KEY is missing (set MINISIGN_SECOND_KEY)"
  [[ $(minisign -v) =~ ^minisign\ ([2-9]|[1-9][0-9]+)\. ]] \
    || die "this $(minisign -v) cannot make post-quantum signatures (needs >= 2.0) — run this inside 'nix develop'"
  signatures+=(latest.json.minisig2)
elif [[ -n ${MINISIGN_SECOND_KEY:-} ]]; then
  die "MINISIGN_SECOND_KEY is set, but minisign.pub at $tag has no post-quantum key"
fi
public_key() { if [[ $1 == *2 ]]; then echo "$MINISIGN_SECOND_PUBKEY"; else echo "$MINISIGN_PUBKEY"; fi; }
secret_key() { if [[ $1 == *2 ]]; then echo "$MINISIGN_SECOND_KEY"; else echo "$MINISIGN_KEY"; fi; }
# -H: refuse the legacy format, as the clients do.
verified() { # MANIFEST SIGNATURE_FILE SIGNATURE_NAME
  minisign -HVm "$1" -x "$2" -p "$(public_key "$3")" >/dev/null 2>&1
}

# Not `gh release view --json databaseId`: that field's name varies
# across gh versions (2.46 spells it `id`), and a failed field lookup
# used to die here as "not a draft" — a wrong diagnosis for a tooling
# gap. The REST list is stable across versions and is authoritative
# about drafts. $tag is regex-vetted above, safe to splice into jq.
mapfile -t release_ids < <(gh api --paginate "repos/$repo/releases?per_page=100" \
  --jq ".[] | select(.draft and .tag_name == \"$tag\") | .id") \
  || die "could not list releases while resolving the $tag draft"
(( ${#release_ids[@]} == 1 )) || die "expected exactly one draft for $tag, found ${#release_ids[@]}"
release_id=${release_ids[0]}

# Exact stage 5/6 inventory derived from .github/workflows/release.yml —
# keep the two in lockstep: an asset added there must be added here, and
# anything the draft carries beyond this list (including the retired
# Windows portable ZIP, cut 2026-07-21) is a fatal discrepancy.
expected=(
  "strop-$version-x86_64-unknown-linux-gnu.tar.gz"
  "strop-$version-x86_64-unknown-linux-gnu-flathub.tar.gz"
  "strop_${version}-1_amd64.deb"
  "strop-${version}-1.x86_64.rpm"
  "strop-$version-aarch64-apple-darwin.dmg"
  "strop-$version-aarch64-apple-darwin-app.tar.gz"
  "strop-$version-x86_64-pc-windows-msvc.exe"
  "strop-$version-x86_64-windows-installer.exe"
  latest.json
)

asset_json() {
  gh api --paginate "repos/$repo/releases/$release_id/assets?per_page=100" \
    --jq '.[] | {id,name,size,digest}' | jq -sc 'sort_by(.name, .id)'
}
asset_json > "$work/assets.initial.json" || die "could not list draft assets"
jq -r '.[].name' "$work/assets.initial.json" > "$work/names.actual"
printf '%s\n' "${expected[@]}" | sort > "$work/names.expected"

# A prior failed signing attempt may leave signatures. They are admitted only
# after verification below; remove them solely from the base inventory diff.
grep -v -E '^latest\.json\.minisig2?$' "$work/names.actual" \
  | sort > "$work/names.base" || true
if ! cmp -s "$work/names.expected" "$work/names.base"; then
  echo "release-sign: exact inventory mismatch between the draft and the expected release.yml asset set:" >&2
  diff -u "$work/names.expected" "$work/names.base" >&2 || true
  die "missing, duplicate, or unexpected draft assets"
fi
[[ $(wc -l < "$work/names.actual") -eq $(sort -u "$work/names.actual" | wc -l) ]] \
  || die "duplicate asset names are present"
if grep -qx latest.json.minisig2 "$work/names.actual" && (( ${#signatures[@]} == 1 )); then
  die "a prior second signature exists, but minisign.pub at $tag has no post-quantum key; re-cut after correcting the signing-key configuration"
fi

mkdir "$work/assets"
gh release download "$tag" --repo "$repo" --dir "$work/assets" \
  --pattern '*' || die "asset download failed"
for asset in "${expected[@]}"; do
  [[ -f $work/assets/$asset ]] || die "missing downloaded $asset"
done
cp "$work/assets/latest.json" "$work/latest.ci.json"

win="strop-$version-x86_64-pc-windows-msvc.exe"
mac="strop-$version-aarch64-apple-darwin-app.tar.gz"
for asset in "$win" "$mac"; do
  size=$(stat -c %s "$work/assets/$asset")
  (( size > 0 && size <= 256*1024*1024 )) \
    || die "$asset is $size bytes — outside the clients' (0, 256 MiB] cap"
done
(( $(stat -c %s "$work/latest.ci.json") <= 1024*1024 )) \
  || die "latest.json exceeds the clients' 1 MiB manifest cap"

pub_date=$(jq -er '.pub_date' "$work/latest.ci.json") || die "pub_date is absent"
notes="https://github.com/$repo/releases/tag/$tag"
entry() {
  local file=$1
  jq -n --arg url "https://github.com/$repo/releases/download/$tag/$file" \
    --arg hash "$(sha256sum "$work/assets/$file" | awk '{print $1}')" \
    --argjson size "$(stat -c %s "$work/assets/$file")" \
    '{url:$url,sha256:$hash,size:$size}'
}
jq -n --arg version "$version" --arg date "$pub_date" --arg notes "$notes" \
  --argjson win "$(entry "$win")" --argjson mac "$(entry "$mac")" \
  '{product:"strop",updater_protocol:1,version:$version,pub_date:$date,notes_url:$notes,targets:{"github-win/x86_64-pc-windows-msvc/exe":$win,"github-mac/aarch64-apple-darwin/app-tar":$mac}}' \
  > "$work/latest.approved.json"
cmp -s "$work/latest.ci.json" "$work/latest.approved.json" \
  || die "manifest differs from downloaded bytes"

# Stage 7 attests assets/*, which includes every payload and latest.json.
# The commit is checked too: a tag deleted and cut again leaves the old one
# in this clone, and with it an old minisign.pub.
for asset in "${expected[@]}"; do
  gh attestation verify "$work/assets/$asset" --repo "$repo" \
    --source-digest "$tag_commit" >/dev/null \
    || die "provenance verification failed for $asset, or it was not built from $tag_commit, which is $tag in this clone (git fetch --tags --force updates it)"
done

for signature in "${signatures[@]}"; do
  if grep -qx "$signature" "$work/names.actual"; then
    verified "$work/latest.approved.json" "$work/assets/$signature" "$signature" \
      || die "a prior $signature does not authenticate this byte-identical manifest; re-cut a higher version"
  fi
done

if command -v spctl >/dev/null 2>&1; then
  mkdir "$work/mac-check"
  tar -xzf "$work/assets/$mac" -C "$work/mac-check"
  xcrun stapler validate "$work/mac-check/Strop.app" \
    || die "notarization staple is absent or pending"
fi

printf '%-54s %11s  %-12s  %s\n' ASSET BYTES SHA256 ATTESTED
for asset in "${expected[@]}"; do
  hash=$(sha256sum "$work/assets/$asset" | awk '{print $1}')
  printf '%-54s %11s  %.12s  yes\n' "$asset" \
    "$(stat -c %s "$work/assets/$asset")" "$hash"
done
echo "Tag commit: $tag_commit"
if (( sign_only )); then
  read -r -p "Type SIGN $tag to sign the manifest (draft stays unpublished): " confirmation
  [[ $confirmation == "SIGN $tag" ]] || die "confirmation was not exact"
else
  read -r -p "Type PUBLISH $tag to sign and publish: " confirmation
  [[ $confirmation == "PUBLISH $tag" ]] || die "confirmation was not exact"
fi

# Sign and check everything before the first upload: a wrong key or a
# mistyped passphrase must leave the draft as it was.
for signature in "${signatures[@]}"; do
  echo "Signing $signature with $(secret_key "$signature")"
  minisign -Sm "$work/latest.approved.json" -s "$(secret_key "$signature")" \
    -p "$(public_key "$signature")" -x "$work/$signature" || die "signing $signature failed"
  verified "$work/latest.approved.json" "$work/$signature" "$signature" \
    || die "$signature does not verify against the public key the release trusts"
done
mutated=1
for signature in "${signatures[@]}"; do
  gh release upload "$tag" --repo "$repo" "$work/$signature" --clobber \
    || die "$signature upload failed"
done

# The final API snapshot is taken immediately before publish. Base asset
# identity/size/digest must be unchanged; only the signatures may differ.
asset_json > "$work/assets.final.json" || die "could not take final asset snapshot"
jq '[.[] | select(.name | test("^latest\\.json\\.minisig2?$") | not)]' \
  "$work/assets.initial.json" > "$work/base.initial.json"
jq '[.[] | select(.name | test("^latest\\.json\\.minisig2?$") | not)]' \
  "$work/assets.final.json" > "$work/base.final.json"
cmp -s "$work/base.initial.json" "$work/base.final.json" \
  || die "draft asset IDs, names, sizes, or digests drifted after approval"
printf '%s\n' "${expected[@]}" "${signatures[@]}" | sort > "$work/names.final.expected"
jq -r '.[].name' "$work/assets.final.json" | sort > "$work/names.final"
cmp -s "$work/names.final.expected" "$work/names.final" \
  || die "final draft inventory drifted after signing"

mkdir "$work/final-download"
gh release download "$tag" --repo "$repo" --dir "$work/final-download" \
  --pattern latest.json --pattern 'latest.json.minisig*' \
  || die "could not re-download final manifest and signatures"
cmp -s "$work/latest.approved.json" "$work/final-download/latest.json" \
  || die "latest.json drifted after approval"
for signature in "${signatures[@]}"; do
  cmp -s "$work/$signature" "$work/final-download/$signature" \
    || die "$signature drifted after signing"
  verified "$work/final-download/latest.json" "$work/final-download/$signature" "$signature" \
    || die "final verification of $signature failed"
done

if (( sign_only )); then
  echo "$tag manifest signed, signature uploaded and re-verified; the draft remains UNPUBLISHED (--sign-only)."
  # Cleanup advice belongs to the v0.0.N rehearsal series alone; telling a
  # real release to delete its draft and tag is how accidents happen.
  if [[ $version == 0.0.* ]]; then
    echo "Rehearsal complete: delete the draft, the tag, and the branch when done."
  else
    echo "Real release: continue with $0 $version (no --sign-only) to verify, publish, and run the canary."
  fi
  exit 0
fi

gh release edit "$tag" --repo "$repo" --draft=false --latest \
  || die "publish failed"

public_base="https://github.com/$repo/releases/latest/download"
public_signatures_ok() {
  local signature
  for signature in "${signatures[@]}"; do
    curl -m 20 -fLsS "$public_base/$signature" -o "$work/public.$signature" \
      && verified "$work/public.latest.json" "$work/public.$signature" "$signature" \
      || return 1
  done
}
canary_ok=false
canary_until=$((SECONDS + 60))
while (( SECONDS < canary_until )); do
  if curl -m 20 -fLsS "$public_base/latest.json" -o "$work/public.latest.json" \
      && [[ $(jq -er '.version' "$work/public.latest.json" 2>/dev/null || true) == "$version" ]] \
      && public_signatures_ok; then
    canary_ok=true
    break
  fi
  sleep 5
done
$canary_ok || published_die "the public latest manifest/signature canary did not serve and authenticate $version within a minute"

canary_asset=$(jq -er '.targets | to_entries[0].value.url | split("/")[-1]' \
  "$work/public.latest.json") || published_die "the public manifest has no payload"
canary_hash=$(jq -er '.targets | to_entries[0].value.sha256' \
  "$work/public.latest.json") || published_die "the public manifest payload has no hash"
curl -m 600 -fLsS "$public_base/$canary_asset" -o "$work/public.payload" \
  || published_die "the public latest payload $canary_asset could not be downloaded"
[[ $(sha256sum "$work/public.payload" | awk '{print $1}') == "$canary_hash" ]] \
  || published_die "the public latest payload $canary_asset failed its manifest hash"
echo "$tag published and public latest canary verified"
