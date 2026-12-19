#!/usr/bin/env bash
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_OS:-}" == Linux ]]
[[ "$(uname -m)" == x86_64 ]]
[[ "$(git rev-parse HEAD)" == "${GITHUB_SHA:?}" ]]
python3 -B -m unittest discover -s scripts/public -p 'test_promote_admission.py' -v
ci_env="${RUNNER_TEMP:?}/public-source-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
python3 -m venv "$ci_env"
image="display-control-qualification:${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}"
cleanup() {
  docker image rm "$image" >/dev/null 2>&1 || true
  rm -rf -- "$ci_env"
}
trap cleanup EXIT
export PYTHONNOUSERSITE=1 PYTHONPATH='' PYTHONDONTWRITEBYTECODE=1
"$ci_env/bin/python" -m pip install --require-hashes -r requirements.lock
"$ci_env/bin/python" -W default -m unittest discover -s tests -v
node --test tests/reader_frontend_checks.mjs
docker compose -f compose/compose.yaml config --quiet
docker compose -f compose/controller.yaml config --quiet
bash scripts/public/smoke_controller.sh
# The image is built from the working tree, so the tests must have left it intact.
changes="$(git status --porcelain)"
if [[ -n "$changes" ]]; then
  printf 'The tests modified the checkout:\n%s\n' "$changes" >&2
  exit 1
fi
docker build --platform linux/amd64 --pull -f Dockerfile -t "$image" .
bash scripts/public/smoke_controller.sh "$image"
# Reuse the received runtime relay qualification, with synthetic fixtures only.
docker run --rm --platform linux/amd64 --network none --read-only \
  --cap-drop ALL --security-opt no-new-privileges \
  --tmpfs /tmp:rw,nosuid,nodev,size=64m \
  --mount "type=bind,source=$PWD/tests,target=/qualification-tests,readonly" \
  --entrypoint python3 "$image" \
  -W default -m unittest discover -s /qualification-tests -p 'test_relay_*.py' -v
if [[ "${GITHUB_WORKFLOW_REF:-}" == "$GITHUB_REPOSITORY/.github/workflows/public-ci.yml@"* ]]; then
  bash scripts/public/blackbox.sh "$image"
fi
bash packaging/public-debian/qualify.sh
