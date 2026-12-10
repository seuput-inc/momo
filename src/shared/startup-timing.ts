/** Launch milestones on the runtime:startup-mark and host timing contracts. */
export type StartupMark =
	| "app-ready"
	| "window-created"
	| "setup-detected"
	| "omp-resolved"
	| "omp-spawned"
	| "bridge-connected"
	| "sidecar-ready"
	| "omp-ready"
	| "renderer-mounted"
	| "first-run-check"
	| "first-run-visible";
