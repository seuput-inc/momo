#!/usr/bin/env bash
# Wait briefly for a sibling producer job (e.g. `bins (macos arm64, release)`) in this workflow run
# to complete so the following cache restore hits instead of compiling a duplicate copy.
# Strictly fail-open: if the job fails, disappears, exceeds the wait budget, or the API errors,
# exits 0 so the caller's normal cache-miss build runs as a fallback.
set -euo pipefail

job_name="${1:?usage: ci-wait-job.sh <job-name> [max-seconds]}"
max_seconds="${2:-240}"
run="repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID"
deadline=$((SECONDS + max_seconds))

while (( SECONDS < deadline )); do
	status=$(gh api "$run/jobs?filter=latest&per_page=100" | jq -r --arg name "$job_name" '.jobs[] | select(.name == $name) | .status' 2>/dev/null || true)
	if [ -z "$status" ] || [ "$status" = "completed" ]; then
		exit 0
	fi
	sleep 5
done
exit 0
