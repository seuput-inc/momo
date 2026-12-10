#!/usr/bin/env bash
# release.yml's `win` and `mac`: wait until this run's `build` job has uploaded
# the `out` artifact (the app bundle, byte-identical on every OS), then download
# it into out/. `needs: build` would start those jobs only after build's whole
# run is over; polling lets them install and set up meanwhile. Needs GH_TOKEN
# with `actions: read`. Fails when build finishes without an artifact.
set -euo pipefail

run="repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID"
until [ "$(gh api "$run/artifacts?name=out" --jq .total_count)" -gt 0 ]; do
	if [ "$(gh api "$run/jobs?filter=latest&per_page=100" --jq '.jobs[] | select(.name == "build") | .status')" = completed ]; then
		echo "::error::The build job ended without uploading out/."
		exit 1
	fi
	sleep 3
done
# A just-uploaded artifact can be listed before its zip is served (`HTTP 404` on
# `/artifacts/<id>/zip`), and a download can drop: try again with a short
# backoff, from an empty out/ each time. The first try is immediate.
attempts=6
for attempt in $(seq 1 "$attempts"); do
	if gh run download "$GITHUB_RUN_ID" --name out --dir out; then
		exit 0
	fi
	if [ "$attempt" -eq "$attempts" ]; then
		echo "::error::Downloading out/ failed $attempts times."
		exit 1
	fi
	delay=$((attempt * 5))
	echo "::warning::Downloading out/ failed (try $attempt/$attempts); trying again in ${delay}s."
	rm -rf out
	sleep "$delay"
done
