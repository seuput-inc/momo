import { CHECKOUT_REFUSAL_PREFIX } from "../../../resources/gui-bridge/modes/checkout-peers-contracts";

/** `?card=pass|fail|cmd|one|live` on the harness appends a work card. pass/fail: finished, two skill reads, files, a type check (failing for `fail`), tests, a dev server, a screenshot, two agents; `pass` also reads one skill by its absolute SKILL.md path and has one write the shared-checkout guard refused. cmd: the checks pass but a push fails. one: a single command. live: the same run still going, its tests running. `&activities=all` gives the run a goal, 12 thoughts and 12 memory look-ups, so its head counts every activity in two digits. `&reads=12` adds that many file reads in a row. */
const SVG =
	'<svg xmlns="http://www.w3.org/2000/svg" width="720" height="320" viewBox="0 0 720 320"><rect width="720" height="320" fill="#faf9f6"/><rect width="720" height="38" fill="#eceae5"/><text x="48" y="94" font-family="sans-serif" font-size="28" fill="#35332e">Project overview</text><rect x="48" y="158" width="288" height="110" rx="8" fill="#efede7"/><rect x="358" y="158" width="314" height="110" rx="8" fill="#efede7"/></svg>';

export type CardVariant = "pass" | "fail" | "cmd" | "one" | "live";
export const CARD_LIVE_CALL = "card-tests";

export function cardTurnMessages(base: number, variant: CardVariant): Record<string, unknown>[] {
	const fail = variant === "fail";
	let at = base;
	const tick = () => {
		at += 3_000;
		return at;
	};
	const step = (
		id: string,
		name: string,
		args: Record<string, unknown>,
		result: { content: unknown[]; details?: Record<string, unknown>; isError?: boolean },
		intent?: string,
	): Record<string, unknown>[] => [
		{
			role: "assistant",
			content: [{ type: "toolCall", id, name, arguments: args, ...(intent ? { intent } : {}) }],
			stopReason: "toolUse",
			timestamp: tick(),
		},
		{
			role: "toolResult",
			toolCallId: id,
			toolName: name,
			...result,
			isError: result.isError ?? false,
			timestamp: tick(),
		},
	];
	// `&longdiff=1`: 120 added lines, the first 2,400 characters long (the phone-width diff captures).
	const longDiff = typeof location !== "undefined" && new URLSearchParams(location.search).has("longdiff");
	const diff = [
		longDiff ? "@@ -1,4 +1,124 @@" : "@@ -1,4 +1,38 @@",
		" export const workspace = {",
		"-  ready: true,",
		...(longDiff ? [`+  const message = "${"x".repeat(2400)}";`] : []),
		...Array.from({ length: longDiff ? 119 : 35 }, (_, i) => `+  check${i + 1}: true,`),
		" };",
	].join("\n");
	const params = new URLSearchParams(typeof location === "undefined" ? "" : location.search);
	const extra =
		params.get("activities") === "all"
			? [
					...step(
						"card-goal",
						"goal",
						{
							op: "set",
							objective: "Ship a work board that reads at a glance on a phone, a tablet and a 4K monitor",
						},
						{ content: [{ type: "text", text: "Goal created" }] },
					),
					...Array.from({ length: 12 }, (_, i) => [
						{
							role: "assistant",
							content: [{ type: "thinking", thinking: `Looking up rule ${i + 1}.` }],
							stopReason: "toolUse",
							timestamp: tick(),
						},
						...step(
							`card-memory-${i}`,
							"momo_recall",
							{ query: `work card rule ${i + 1}` },
							{ content: [{ type: "text", text: "One rule found" }] },
						),
					]).flat(),
				]
			: [];
	const reads = Array.from({ length: Number(params.get("reads") ?? 0) }, (_, i) =>
		step(
			`card-read-${i}`,
			"read",
			// What the bridge adds to a read that folds into one row with its neighbours.
			{ path: `src/panel-${i + 1}.ts`, __ompReadGroup: { path: `src/panel-${i + 1}.ts` } },
			{ content: [{ type: "text", text: `export const panel = ${i + 1};` }] },
		),
	).flat();
	if (variant === "one") {
		// A finished turn with a scrollable todo snapshot and an unbroken task title.
		const todos = params.get("todos") === "long";
		const tasks = Array.from({ length: 24 }, (_, index) => ({
			content: index ? `작업 항목 ${index + 1}` : `긴 제목 ${"LongUnbrokenTaskTitle".repeat(14)}`,
			status: index < 8 ? "completed" : index === 8 ? "in_progress" : "pending",
		}));
		return [
			{ role: "user", content: "Add the workspace state and check it.", timestamp: base },
			...(todos
				? step(
						"card-todos",
						"todo",
						{ op: "done", task: tasks[0]?.content },
						{
							content: [{ type: "text", text: "Todos updated" }],
							details: { op: "done", phases: [{ name: "Tasks", tasks }], storage: "session" },
						},
					)
				: []),
			...reads,
			...step(
				"card-status",
				"bash",
				{ command: "git status --short", intent: "Checking what changed" },
				{ content: [{ type: "text", text: " M src/workspace.ts" }], details: { exitCode: 0 } },
				"Checking what changed",
			),
			{
				role: "assistant",
				content: [{ type: "text", text: "Done. One file is modified." }],
				stopReason: "stop",
				timestamp: tick(),
			},
		];
	}
	return [
		{ role: "user", content: "Add the workspace state and check it.", timestamp: base },
		...extra,
		...reads,
		...step(
			"card-skill",
			"read",
			{ path: "skill://tdd", intent: "Reading the tdd skill" },
			{ content: [{ type: "text", text: "# Test-driven development" }] },
		),
		...step(
			"card-skill-2",
			"read",
			{ path: "skill://how/SKILL.md", intent: "Reading the how skill" },
			{ content: [{ type: "text", text: "# How" }] },
		),
		...(variant === "pass"
			? step(
					"card-skill-3",
					"read",
					{
						path: "/Users/dev/projects/momo/.claude/skills/review/SKILL.md",
						intent: "Reading the review skill",
					},
					{ content: [{ type: "text", text: "# Review" }] },
				)
			: []),
		...step(
			"card-types",
			"bash",
			{ command: "bun run check:types", intent: "Checking the workspace types" },
			fail
				? {
						content: [
							{
								type: "text",
								text: "$ tsc --noEmit\nsrc/workspace.ts(3,3): error TS2322: Type 'string' is not assignable to type 'boolean'.\nerror: script \"check:types\" exited with code 2",
							},
						],
						details: { exitCode: 2 },
					}
				: {
						content: [{ type: "text", text: "$ tsc --noEmit\nChecking renderer components…" }],
						details: { exitCode: 0 },
					},
			"Checking the workspace types",
		),
		...step(
			"card-write",
			"write",
			{
				path: "src/workspace.ts",
				content: "export const workspace = {\n  title: 'Live work',\n  ready: true,\n};\n",
			},
			{ content: [{ type: "text", text: "Wrote src/workspace.ts" }] },
		),
		...(variant === "pass"
			? step(
					"card-refused",
					"write",
					{ path: "src/settings.test.ts", content: "export {};\n" },
					{
						content: [
							{
								type: "text",
								text: `${CHECKOUT_REFUSAL_PREFIX}: writing src/settings.test.ts whole (write) would drop the other session's uncommitted changes to it.\nSettings test race has uncommitted changes there.\nChange it with the edit tool: it applies only your lines.`,
							},
						],
						isError: true,
					},
				)
			: []),
		...step(
			"card-edit",
			"edit",
			{ path: "src/workspace.ts", edits: [{ old_text: "  ready: true,", new_text: "  ready: false," }] },
			{ content: [{ type: "text", text: "Updated workspace state" }], details: { diff } },
		),
		...step(
			"card-task",
			"task",
			{
				tasks: [
					{ name: "WorkspaceScout", task: "Read the workspace state" },
					{ name: "WorkspaceReview", task: "Review accessibility" },
				],
			},
			{
				content: [{ type: "text", text: "Agents finished" }],
				details: {
					results: [
						{ id: "WorkspaceScout", agent: "explore", output: "Workspace has 5 lines.", exitCode: 0 },
						{ id: "WorkspaceReview", agent: "explore", output: "Workspace has 5 lines.", exitCode: 0 },
					],
				},
			},
		),
		...step(
			"card-shot",
			"browser",
			{ action: "run", code: "await tab.screenshot()", url: "https://example.com/workspace" },
			{
				content: [{ type: "image", mimeType: "image/svg+xml", data: btoa(SVG) }],
				details: { url: "https://example.com/workspace" },
			},
		),
		...(variant === "live"
			? [
					{
						role: "assistant",
						content: [
							{
								type: "toolCall",
								id: CARD_LIVE_CALL,
								name: "bash",
								arguments: { command: "bunx vitest run", intent: "Running the workspace tests" },
								intent: "Running the workspace tests",
							},
						],
						stopReason: "toolUse",
						timestamp: tick(),
					},
				]
			: [
					...step(
						"card-tests",
						"bash",
						{ command: "bunx vitest run", intent: "Running the workspace tests" },
						{
							content: [
								{
									type: "text",
									text: " Test Files  4 passed (4)\n      Tests  128 passed (128)\n   Duration  2.31s",
								},
							],
							details: { exitCode: 0 },
						},
						"Running the workspace tests",
					),
					...step(
						"card-dev",
						"bash",
						{ command: "bun run dev", intent: "Starting the dev server" },
						{
							content: [
								{
									type: "text",
									text: "$ vite\n\n  VITE v7.1.2  ready in 312 ms\n\n  ➜  Local:   http://localhost:5173/",
								},
							],
							details: { exitCode: 0 },
						},
						"Starting the dev server",
					),
				]),
		...(variant === "cmd"
			? step(
					"card-push",
					"bash",
					{ command: "git push origin main", intent: "Publishing the branch" },
					{
						content: [
							{
								type: "text",
								text: "remote: Permission to momo/momo.git denied to automation.\nfatal: unable to access 'https://github.com/momo/momo.git/': The requested URL returned error: 403\nCommand exited with code 128",
							},
						],
						details: { exitCode: 128 },
						isError: true,
					},
					"Publishing the branch",
				)
			: []),
		...(variant === "live"
			? []
			: [
					{
						role: "assistant",
						content: [{ type: "text", text: "Done. The workspace state is in place." }],
						stopReason: "stop",
						timestamp: tick(),
					},
				]),
	];
}
