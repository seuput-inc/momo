#!/usr/bin/env bash
# Cache consumers can rebuild on a miss. Artifact consumers must see a successful
# upload in this run and the packaging job's checks must pass before they launch the app.
set -euo pipefail
job_name="${1:?usage: ci-wait-job.sh <job-name> [seconds] [step|--require-success] [--required]}"
deadline=$((SECONDS + ${2:-240}))
step=${3:-}
required=${4:-}
if [[ "$step" == --require-success ]]; then step=; required=--required; fi
run="repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID"

while (( SECONDS < deadline )); do
  if state=$(gh api "$run/jobs?filter=latest&per_page=100" | jq -er --arg name "$job_name" --arg step "$step" '
    [.jobs[] | select(.name == $name)] | if length != 1 then "missing" else
    .[0] | if .status == "completed" and .conclusion != "success" then "failed"
    elif $step == "" then .conclusion // "waiting"
    elif any(.steps[]; .name == $step and .conclusion == "success") then "success"
    elif .status == "completed" then "missing step"
    else "waiting" end end'); then
    # Native jq can emit CRLF when launched from Git Bash on Windows.
    case "${state%$'\r'}" in
      success) exit 0 ;;
      failed|"missing step") break ;;
      missing) [[ "$required" == --required ]] || exit 0 ;;
    esac
  elif [[ "$required" != --required ]]; then exit 0
  fi
  # Six app shards and the update gates share the API budget. Give the single
  # installer producer a shorter wait because all the update tests follow it.
  case "${GITHUB_JOB:-}:$job_name:$step" in
    win:bins-win*|*:bins-linux:*) sleep 5 ;;
    *:bins-win*|*:bins-mac:*|*:"Upload update candidate") sleep 12 ;;
    *) sleep 3 ;;
  esac
done
if [[ "$required" == --required ]]; then
  echo "::error::No successful ${step:-completion} for $job_name in run $GITHUB_RUN_ID"
  exit 1
fi
