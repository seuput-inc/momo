import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

// A PR can publish an artifact with the same name. Trust only this repository's
// earlier main releases, including a completed compile followed by a failed test.
export function previousSnapshot(runs, artifacts, env) {
	const repo = Number(env.GITHUB_REPOSITORY_ID);
	for (const run of runs) {
		if (
			run.path !== ".github/workflows/release.yml" ||
			run.status !== "completed" ||
			!["push", "workflow_dispatch"].includes(run.event) ||
			run.head_branch !== "main" ||
			run.repository?.id !== repo ||
			run.head_repository?.id !== repo ||
			!Number.isSafeInteger(run.id) ||
			!Number.isSafeInteger(run.run_number) ||
			run.run_number < 1 ||
			!/^[a-f0-9]{40}$/.test(run.head_sha) ||
			!(run.run_number < Number(env.GITHUB_RUN_NUMBER))
		) continue;
		const match = artifacts.find(a =>
			a.name === env.KEY &&
			a.expired === false &&
			Number.isSafeInteger(a.id) &&
			/^sha256:[a-f0-9]{64}$/.test(a.digest) &&
			a.workflow_run?.id === run.id &&
			a.workflow_run.head_sha === run.head_sha &&
			a.workflow_run.head_branch === "main" &&
			a.workflow_run.repository_id === repo &&
			a.workflow_run.head_repository_id === repo,
		);
		if (match) return { run: run.id, artifact: match.id };
	}
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
	const read = name => JSON.parse(readFileSync(join(process.env.RUNNER_TEMP, `compiler-${name}.json`), "utf8"));
	const selected = previousSnapshot(read("runs").workflow_runs, read("artifacts").artifacts, process.env);
	if (selected) console.log(`run=${selected.run}\nartifact=${selected.artifact}`);
}
