#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail
umask 077

repository=TWTCloud/twt-cast
workflow=.github/workflows/public-ci.yml
channel_workflow=.github/workflows/public-channels.yml
image=ghcr.io/twtcloud/twt-cast
receipt_tool=(bash "$(dirname -- "${BASH_SOURCE[0]}")/channel-receipt.sh")
bundle_tool=(bash "$(dirname -- "${BASH_SOURCE[0]}")/channel-debian-bundle.sh")

fail() {
  printf 'Public channels: %s\n' "$*" >&2
  exit 1
}

[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted &&
   "${RUNNER_OS:-}" == Linux && "$(uname -m)" == x86_64 &&
   "${GITHUB_REPOSITORY:-}" == "$repository" && "${GITHUB_REF:-}" == refs/heads/main &&
   "${GITHUB_WORKFLOW_REF:-}" == "$repository/$channel_workflow@refs/heads/main" &&
   "$(git rev-parse HEAD)" == "${GITHUB_SHA:?}" ]] || fail 'Expected the hosted main channel workflow.'

number() {
  [[ "$1" =~ ^[1-9][0-9]{0,14}$ ]] || fail "Invalid $2."
}

revision() {
  [[ "$1" =~ ^[0-9a-f]{40}$ ]] || fail 'Invalid source commit.'
}

file_digest() {
  local sum
  sum="$(sha256sum < "$1")"
  printf 'sha256:%s\n' "${sum%% *}"
}

workspace=""
cleanup() {
  if [[ -n "$workspace" ]]; then
    rm -rf -- "$workspace"
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

extract_candidate() {
  python3 -I - "$1" "$2" <<'PYTHON'
from pathlib import Path
import re
import shutil
import stat
import sys
from zipfile import ZipFile

root = Path(sys.argv[2])
fixed_files = {
    "candidate/index.json", "candidate/oci-layout",
    "debian/build-manifest.json", "debian/SHA256SUMS", "receipt.json",
}
directories = {"candidate/", "candidate/blobs/", "candidate/blobs/sha256/", "debian/"}
blob = re.compile(r"candidate/blobs/sha256/[0-9a-f]{64}")
archive = re.compile(
    r"debian/twt-cast(?:-client|-server)?_[0-9A-Za-z.+:~\-]+_(?:amd64|all)\.deb"
)

with ZipFile(sys.argv[1]) as candidate:
    seen = set()
    files = set()
    for member in candidate.infolist():
        name = member.filename
        if name != member.orig_filename or name in seen:
            sys.exit("Ambiguous qualification archive entry")
        seen.add(name)
        kind = stat.S_IFMT(member.external_attr >> 16)
        if member.is_dir() and name in directories and kind in (0, stat.S_IFDIR):
            continue
        if kind not in (0, stat.S_IFREG) or not (
            name in fixed_files or blob.fullmatch(name) or archive.fullmatch(name)
        ):
            sys.exit("Unexpected qualification archive entry")
        files.add(name)
    if not fixed_files <= files or sum(bool(archive.fullmatch(name)) for name in files) != 3:
        sys.exit("Incomplete qualification archive")

    root.mkdir()
    for name in files:
        target = root / name
        target.parent.mkdir(parents=True, exist_ok=True)
        with candidate.open(name) as source, target.open("xb") as destination:
            shutil.copyfileobj(source, destination)
PYTHON
}

prepare() {
  local run_id="$1" attempt="$2" commit="$3" ordinal="$4" approved_id="$5" destination="$6"
  local runner_dir workflow_id artifact_name artifact_id archive_digest archive_size
  local tested_manifest debian_manifest
  number "$run_id" 'qualification run ID'
  number "$attempt" 'qualification attempt'
  revision "$commit"
  number "$ordinal" 'qualification ordinal'
  number "${GITHUB_REPOSITORY_ID:?}" 'repository ID'
  if [[ -n "$approved_id" || "$GITHUB_EVENT_NAME" != workflow_run ]]; then
    number "$approved_id" 'qualification artifact ID'
  fi
  case "$GITHUB_EVENT_NAME" in
    workflow_run|workflow_dispatch) ;;
    *) fail 'Unexpected channel workflow event.' ;;
  esac

  runner_dir="$(realpath -e -- "${RUNNER_TEMP:?}")"
  [[ ! -e "$destination" && ! -L "$destination" ]] || fail 'Candidate output already exists.'
  destination="$(realpath -m -- "$destination")"
  [[ "$destination" == "$runner_dir/"* && -d "$(dirname -- "$destination")" ]] ||
    fail 'Expected a new candidate output in the runner temporary directory.'
  workspace="$(mktemp -d -- "$runner_dir/channel-artifact.XXXXXXXX")"

  workflow_id="$(
    gh api "repos/$repository/actions/workflows/public-ci.yml" |
      jq -er --arg path "$workflow" 'select(.path == $path and .name == "Public source qualification") | .id'
  )" || fail 'The qualification workflow identity could not be established.'
  number "$workflow_id" 'qualification workflow ID'
  gh api "repos/$repository/actions/runs/$run_id/attempts/$attempt" |
    jq -e --arg run "$run_id" --arg attempt "$attempt" --arg workflow "$workflow_id" \
      --arg path "$workflow" --arg commit "$commit" --arg ordinal "$ordinal" \
      --arg repository "$GITHUB_REPOSITORY_ID" '
      (.id | tostring) == $run and (.run_attempt | tostring) == $attempt and
      (.workflow_id | tostring) == $workflow and .path == $path and
      (.run_number | tostring) == $ordinal and .head_sha == $commit and
      .event == "push" and .head_branch == "main" and
      .status == "completed" and .conclusion == "success" and
      (.repository.id | tostring) == $repository and .repository.private == false and
      (.head_repository.id | tostring) == $repository
    ' >/dev/null || fail 'Expected a successful qualification of the exact push to main.'

  artifact_name="twt-cast-test-$ordinal-$attempt-$commit"
  artifact_id="$(
    gh api --paginate "repos/$repository/actions/runs/$run_id/artifacts?per_page=100" |
      jq -ers --arg name "$artifact_name" '
        [.[].artifacts[] | select(.name == $name)] |
        select(length == 1) | .[0] | select(.expired == false) | .id
      '
  )" || fail 'Expected exactly one current artifact for this qualification attempt.'
  number "$artifact_id" 'qualification artifact ID'
  [[ -z "$approved_id" || "$artifact_id" == "$approved_id" ]] || fail 'The approved artifact ID differs.'

  gh api "repos/$repository/actions/artifacts/$artifact_id" > "$workspace/artifact.json"
  jq -e --arg id "$artifact_id" --arg name "$artifact_name" --arg run "$run_id" \
    --arg repository "$GITHUB_REPOSITORY_ID" --arg commit "$commit" '
      (.id | tostring) == $id and .name == $name and .expired == false and
      (.workflow_run.id | tostring) == $run and
      (.workflow_run.repository_id | tostring) == $repository and
      (.workflow_run.head_repository_id | tostring) == $repository and
      .workflow_run.head_branch == "main" and .workflow_run.head_sha == $commit and
      (.digest | type == "string" and test("\\Asha256:[0-9a-f]{64}\\z")) and
      (.size_in_bytes | type == "number" and . > 0 and floor == .)
    ' "$workspace/artifact.json" >/dev/null || fail 'Artifact metadata is inconsistent with the qualification.'
  archive_digest="$(jq -er .digest "$workspace/artifact.json")"
  archive_size="$(jq -er .size_in_bytes "$workspace/artifact.json")"
  gh api "repos/$repository/actions/artifacts/$artifact_id/zip" > "$workspace/artifact.zip"
  [[ "$(stat -c '%s' -- "$workspace/artifact.zip")" == "$archive_size" &&
     "$(file_digest "$workspace/artifact.zip")" == "$archive_digest" ]] ||
    fail 'Qualification artifact bytes differ from GitHub metadata.'

  extract_candidate "$workspace/artifact.zip" "$workspace/candidate"
  "${receipt_tool[@]}" verify "$commit" "$ordinal" "$workspace/candidate/candidate" \
    "$workspace/candidate/debian" "$workspace/candidate/receipt.json"
  tested_manifest="$(jq -er .image.manifest_digest "$workspace/candidate/receipt.json")"
  debian_manifest="$(file_digest "$workspace/candidate/debian/build-manifest.json")"
  jq -e --arg ordinal "$ordinal" --arg debian "$debian_manifest" '
    .annotations["io.twtcloud.twt-cast.candidate.ordinal"] == $ordinal and
    .annotations["io.twtcloud.twt-cast.debian.build-manifest.digest"] == $debian
  ' "$workspace/candidate/candidate/blobs/sha256/${tested_manifest#sha256:}" >/dev/null ||
    fail 'The qualified image does not bind this Debian manifest and candidate number.'
  mv -T --no-clobber -- "$workspace/candidate" "$destination"
  [[ ! -e "$workspace/candidate" ]] || fail 'Candidate output appeared during preparation.'
  printf 'artifact_id=%s\n' "$artifact_id" >> "${GITHUB_OUTPUT:?}"
}

remote_digest() {
  local authfile="$1" tag="$2" sum
  sum="$(skopeo inspect --authfile "$authfile" --raw "docker://$image:$tag" | sha256sum)" ||
    fail 'The image tag could not be resolved.'
  printf 'sha256:%s\n' "${sum%% *}"
}

copy_to_registry() {
  local authfile="$1" layout="$2" tag="$3" expected="$4"
  skopeo copy --authfile "$authfile" --preserve-digests "oci:$layout:candidate" "docker://$image:$tag"
  [[ "$(remote_digest "$authfile" "$tag")" == "$expected" ]] || fail 'Registry manifest digest differs.'
}

verify_registry_debian() {
  local registry_config="$1" tag="$2" image_digest="$3" receipt="$4" destination="$5"
  local expected_bundle_digest="$6" manifest_digest
  manifest_digest="$(
    oras manifest fetch --registry-config "$registry_config" --descriptor "$image:$tag" |
      jq -er '
        select(.mediaType == "application/vnd.oci.image.manifest.v1+json") |
        .digest | select(type == "string" and test("\\Asha256:[0-9a-f]{64}\\z"))
      '
  )" || fail 'The published Debian bundle could not be resolved.'
  [[ -z "$expected_bundle_digest" || "$manifest_digest" == "$expected_bundle_digest" ]] ||
    fail 'The published Debian bundle differs from its OCI layout.'
  oras cp --from-registry-config "$registry_config" --to-oci-layout \
    "$image@$manifest_digest" "$workspace/published-debian:bundle"
  "${bundle_tool[@]}" extract "$workspace/published-debian" "$image_digest" "$destination"
  cmp -s -- "$receipt" "$destination/receipt.json" ||
    fail 'The published Debian receipt differs from the qualified receipt.'
  printf 'image_digest=%s\nbundle_digest=%s\n' "$image_digest" "$manifest_digest" >> "${GITHUB_OUTPUT:?}"
}

publish() {
  local channel="$1" commit="$2" ordinal="$3" attempt="$4" candidate="$5" allow_rollback="$6"
  local expected authfile tags test_tag bundle_tag bundle_digest destination current previous_commit ancestry
  revision "$commit"
  number "$ordinal" 'qualification ordinal'
  number "$attempt" 'qualification attempt'
  [[ "${PUBLIC_CHANNELS_ENABLED:-}" == true ]] || fail 'Public channels are disabled.'
  case "$channel:$GITHUB_EVENT_NAME:$allow_rollback" in
    test:workflow_run:false) ;;
    stable:workflow_dispatch:true|stable:workflow_dispatch:false)
      [[ "${PUBLISH_STABLE:-}" == true && "${GITHUB_ACTOR_ID:-}" == 98914022 &&
         "${GITHUB_ACTOR:-}" == williamboglietti && "${GITHUB_TRIGGERING_ACTOR:-}" == williamboglietti ]] ||
        fail 'Stable publication requires William’s approval.'
      ;;
    *) fail 'Unexpected channel publication request.' ;;
  esac

  "${receipt_tool[@]}" verify "$commit" "$ordinal" "$candidate/candidate" "$candidate/debian" "$candidate/receipt.json"
  expected="$(jq -er .image.manifest_digest "$candidate/receipt.json")"
  workspace="$(mktemp -d -- "${RUNNER_TEMP:?}/channel-registry.XXXXXXXX")"
  authfile="$workspace/registry-auth.json"
  printf '%s\n' "${GH_TOKEN:?}" | skopeo login --authfile "$authfile" \
    --username "$GITHUB_ACTOR" --password-stdin ghcr.io
  tags="$(bash "$(dirname -- "${BASH_SOURCE[0]}")/registry-tags.sh" "$authfile" "$image")"

  # Reruns have the same ordinal. Once a test candidate exists, a later
  # attempt can use its tag only if the qualified image and archives match.
  test_tag="test-$ordinal-$commit"
  bundle_tag="debian-${expected#sha256:}"
  bundle_digest=''
  if jq -e --arg tag "$test_tag" '.Tags | index($tag) != null' <<< "$tags" >/dev/null; then
    [[ "$(remote_digest "$authfile" "$test_tag")" == "$expected" ]] ||
      fail 'The exact test tag already has different bytes.'
  elif [[ "$channel" == stable ]]; then
    fail 'The exact test tag must be published before promotion.'
  fi

  if [[ "$channel" == test ]]; then
    destination="$workspace/verified-debian"
    if ! jq -e --arg tag "$bundle_tag" '.Tags | index($tag) != null' <<< "$tags" >/dev/null; then
      bundle_digest="$("${bundle_tool[@]}" build "$candidate/debian" "$candidate/receipt.json" "$workspace/debian-layout")"
      oras cp --from-oci-layout --to-registry-config "$authfile" \
        "$workspace/debian-layout:bundle" "$image:$bundle_tag"
    fi
  else
    destination="$RUNNER_TEMP/stable-debian"
  fi
  verify_registry_debian "$authfile" "$bundle_tag" "$expected" "$candidate/receipt.json" \
    "$destination" "$bundle_digest"

  if [[ "$channel" == test ]] &&
      ! jq -e --arg tag "$test_tag" '.Tags | index($tag) != null' <<< "$tags" >/dev/null; then
    copy_to_registry "$authfile" "$candidate/candidate" "$test_tag" "$expected"
  fi

  if jq -e --arg tag "$channel" '.Tags | index($tag) != null' <<< "$tags" >/dev/null; then
    current="$(remote_digest "$authfile" "$channel")"
    if [[ "$current" == "$expected" ]]; then
      printf '%s already points to %s\n' "$channel" "$expected"
      return
    fi
    previous_commit="$(
      skopeo inspect --authfile "$authfile" --config "docker://$image@$current" |
        jq -er --arg source "https://github.com/$repository" '
          .config.Labels | select(.["org.opencontainers.image.source"] == $source) |
          .["org.opencontainers.image.revision"]
        '
    )"
    revision "$previous_commit"
    ancestry="$(gh api "repos/$repository/compare/$previous_commit...$commit" --jq .status)"
    case "$ancestry:$channel:$allow_rollback" in
      ahead:*|behind:stable:true) ;;
      behind:test:false|identical:test:false)
        printf 'The exact test tag %s is available. The test pointer keeps its present candidate.\n' "$test_tag"
        return
        ;;
      identical:stable:*) fail 'The stable commit already has a different published digest.' ;;
      *) fail 'The candidate would move the channel backwards or outside its history.' ;;
    esac
  fi
  copy_to_registry "$authfile" "$candidate/candidate" "$channel" "$expected"
  printf 'Verified %s at %s\n' "$channel" "$expected"
}

[[ $# == 7 ]] || fail 'Usage: publish-channel.sh prepare RUN ATTEMPT SHA ORDINAL ARTIFACT_ID DESTINATION
       publish-channel.sh publish CHANNEL SHA ORDINAL ATTEMPT CANDIDATE_DIR ALLOW_ROLLBACK'
case "$1" in
  prepare) shift; prepare "$@" ;;
  publish) shift; publish "$@" ;;
  *) fail 'Unexpected channel operation.' ;;
esac
