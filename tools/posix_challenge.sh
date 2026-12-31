#!/usr/bin/env bash
# Run the Independent POSIX AWK Challenge against hawkr.
#
# The challenge lives in a separate repository. This script never edits
# that tree. It checks out tag v0.6 (commit
# b46ea063c6d25372b6a2010ac537ca19a8fd1b1e) and runs the challenge's own
# runner and summariser. The process fails if any portable case fails.
# Observational mismatches are reported and do not fail the run.
#
# usage: tools/posix_challenge.sh [--hawkr PATH]
#
# Environment:
#   AWK_POSIX_CHALLENGE  an existing checkout to reuse, if it is already
#                        at the pinned commit. Otherwise a fresh clone is
#                        made in a temporary directory.
#   HAWKR                the hawkr binary (default: target/release/hawkr)
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$PWD

CHALLENGE_URL=https://github.com/spacefilm900/awk-posix-challenge.git
CHALLENGE_TAG=v0.6
CHALLENGE_SHA=b46ea063c6d25372b6a2010ac537ca19a8fd1b1e

HAWKR=${HAWKR:-$ROOT/target/release/hawkr}
while [[ $# -gt 0 ]]; do
  case $1 in
    --hawkr)
      HAWKR=$2
      shift 2
      ;;
    *)
      echo "usage: tools/posix_challenge.sh [--hawkr PATH]" >&2
      exit 2
      ;;
  esac
done

if [[ $HAWKR != /* ]]; then
  HAWKR="$ROOT/$HAWKR"
fi
if [[ ! -x $HAWKR ]]; then
  echo "posix_challenge: $HAWKR not found (run cargo build --release first)" >&2
  exit 2
fi
# The challenge runner starts each case in a temporary directory and
# splits --cmd with shlex, so the path must be absolute and one token.
HAWKR=$(python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$HAWKR")
HAWKR_CMD=$(python3 -c 'import shlex, sys; print(shlex.join([sys.argv[1]]))' "$HAWKR")

WORKDIR=
cleanup() {
  if [[ -n ${WORKDIR} ]]; then
    rm -rf "$WORKDIR"
  fi
}
trap cleanup EXIT

reuse=
if [[ -n ${AWK_POSIX_CHALLENGE:-} && -d ${AWK_POSIX_CHALLENGE}/.git ]]; then
  got=$(git -C "$AWK_POSIX_CHALLENGE" rev-parse HEAD)
  if [[ $got == "$CHALLENGE_SHA" ]]; then
    reuse=$AWK_POSIX_CHALLENGE
  else
    echo "posix_challenge: $AWK_POSIX_CHALLENGE is at $got, not $CHALLENGE_SHA; cloning a fresh copy" >&2
  fi
fi

if [[ -n $reuse ]]; then
  CHALLENGE=$reuse
else
  WORKDIR=$(mktemp -d "${TMPDIR:-/tmp}/awk-posix-challenge.XXXXXX")
  git -c advice.detachedHead=false clone --quiet --branch "$CHALLENGE_TAG" --depth 1 "$CHALLENGE_URL" "$WORKDIR/src"
  got=$(git -C "$WORKDIR/src" rev-parse HEAD)
  if [[ $got != "$CHALLENGE_SHA" ]]; then
    echo "posix_challenge: tag $CHALLENGE_TAG resolved to $got, expected $CHALLENGE_SHA" >&2
    exit 1
  fi
  CHALLENGE=$WORKDIR/src
fi

echo "posix_challenge: using $CHALLENGE at $CHALLENGE_SHA ($CHALLENGE_TAG)"
echo "posix_challenge: interpreter $HAWKR"

REPORT=$(mktemp "${TMPDIR:-/tmp}/hawkr-challenge.XXXXXX.json")
trap 'rm -f "$REPORT"; cleanup' EXIT

set +e
python3 "$CHALLENGE/tools/runner.py" --cmd "$HAWKR_CMD" --label hawkr --output "$REPORT"
runner_status=$?
set -e

python3 "$CHALLENGE/tools/summarize.py" "$REPORT"

# The runner already exits nonzero when a portable case fails
# (--gate-classifications defaults to portable). Keep that status.
exit "$runner_status"
