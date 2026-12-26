/**
 * The style guide's A2UI samples, as an agent would send them: one release summary that uses the display components of
 * Momo's catalog (Badge, Progress, Stat, Table, Chart, Code, Callout) with a Card, Tabs and Buttons, and one UI change report
 * with the comparison, picture and outline components (ImageCompare, Gallery, Steps, KeyValue, FileTree, Accordion).
 */

const CATALOG_ID = "https://github.com/seuput-inc/momo/a2ui/v1";

export const A2UI_SHOWCASE: readonly unknown[] = [
	{
		version: "1.0",
		createSurface: {
			surfaceId: "styleguide_release",
			catalogId: CATALOG_ID,
			components: [
				{ id: "root", component: "Card", child: "body" },
				{ id: "body", component: "Column", children: ["head", "stats", "bars", "tabs", "note", "actions"] },
				{ id: "head", component: "Row", justify: "spaceBetween", align: "center", children: ["title", "state"] },
				{ id: "title", component: "Text", text: "**Release v0.112.0**" },
				{ id: "state", component: "Badge", label: "Ready", tone: "success" },
				{ id: "stats", component: "Row", children: ["s_tests", "s_size", "s_time"] },
				{ id: "s_tests", component: "Stat", label: "Tests", value: "1,204", delta: "+38", tone: "success" },
				{
					id: "s_size",
					component: "Stat",
					label: "First screen JS",
					value: "2.16 MB",
					delta: "+1.6 KB",
					tone: "warning",
				},
				{
					id: "s_time",
					component: "Stat",
					label: "Build",
					value: "48 s",
					caption: "Mac mini, cold cache",
					trend: { "@path": "/buildSeconds" },
				},
				{ id: "bars", component: "Column", children: ["p_rollout", "p_review"] },
				{ id: "p_rollout", component: "Progress", label: "Rollout", value: { "@path": "/rollout" } },
				{ id: "p_review", component: "Progress", label: "Review", value: 3, max: 4, tone: "success" },
				{
					id: "tabs",
					component: "Tabs",
					tabs: [
						{ title: "Checks", child: "checks" },
						{ title: "Build time", child: "build_time" },
						{ title: "Command", child: "command" },
					],
				},
				{
					id: "build_time",
					component: "Chart",
					kind: "line",
					labels: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
					series: [{ label: "Seconds", values: { "@path": "/buildSeconds" } }],
					description: "Build time fell from 71 to 48 seconds this week.",
				},
				{
					id: "checks",
					component: "Table",
					columns: [
						{ key: "check", label: "Check" },
						{ key: "platform", label: "Platform" },
						{ key: "ms", label: "Time (ms)", align: "end" },
						{ key: "result", label: "Result", align: "center" },
					],
					rows: { "@path": "/checks" },
				},
				{
					id: "command",
					component: "Code",
					language: "bash",
					code: "bun run build\nbunx vitest run src/renderer/components/tools/ToolRegistry.test.tsx",
				},
				{
					id: "note",
					component: "Callout",
					tone: "warning",
					title: "One bundle grew",
					body: "The first screen gained **1.6 KB**; it stays under the budget.",
				},
				{ id: "actions", component: "Row", justify: "end", children: ["later", "ship"] },
				{ id: "later", component: "Button", child: "later_label", action: { event: { name: "later" } } },
				{ id: "later_label", component: "Text", text: "Later" },
				{
					id: "ship",
					component: "Button",
					variant: "primary",
					child: "ship_label",
					action: { event: { name: "ship" } },
				},
				{ id: "ship_label", component: "Text", text: "Ship" },
			],
			dataModel: {
				buildSeconds: [71, 66, 68, 59, 61, 52, 48],
				rollout: 64,
				checks: [
					{ check: "Unit tests", platform: "macOS", ms: "41,208", result: "✓" },
					{ check: "Type check", platform: "All", ms: "18,940", result: "✓" },
					{ check: "Bundle budget", platform: "Phone", ms: "2,311", result: "✓" },
					{ check: "E2E smoke", platform: "Windows", ms: "96,402", result: "…" },
				],
			},
		},
	},
];

/** A drawn window for the samples: the page never reads a file or an address for them. */
function sketch(background: string, panel: string, accent: string, rows: number, wide: boolean): string {
	const lines = Array.from(
		{ length: rows },
		(_, row) =>
			`<rect x="${wide ? 170 : 210}" y="${70 + row * (wide ? 26 : 44)}" width="${(wide ? 420 : 340) - (row % 3) * 60}" height="${wide ? 12 : 18}" rx="4" fill="${panel}"/>`,
	).join("");
	const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360" viewBox="0 0 640 360"><rect width="640" height="360" fill="${background}"/><rect width="${wide ? 140 : 180}" height="360" fill="${panel}"/><circle cx="24" cy="24" r="8" fill="${accent}"/>${lines}<rect x="${wide ? 170 : 210}" y="24" width="150" height="22" rx="6" fill="${accent}"/></svg>`;
	return `data:image/svg+xml,${encodeURIComponent(svg)}`;
}

const BEFORE = sketch("#f6f3ee", "#ddd6ca", "#b4643c", 6, false);
const AFTER = sketch("#ffffff", "#e6e8ec", "#e8794a", 10, true);
const DARK = sketch("#17181b", "#2b2d33", "#f0936a", 10, true);

export const A2UI_REPORT_SHOWCASE: readonly unknown[] = [
	{
		version: "1.0",
		createSurface: {
			surfaceId: "styleguide_report",
			catalogId: CATALOG_ID,
			components: [
				{
					id: "root",
					component: "Column",
					children: ["compare", "facts", "steps", "shots", "strip", "tree", "more"],
				},
				{
					id: "compare",
					component: "ImageCompare",
					before: BEFORE,
					after: AFTER,
					initialPosition: 45,
					caption: "The list is denser: 10 rows where 6 fit.",
				},
				{
					id: "facts",
					component: "KeyValue",
					items: [
						{ label: "Branch", value: "feat/dense-list", code: true },
						{ label: "Commit", value: "3f9c2ab", code: true },
						{ label: "Checks", value: "Passed", tone: "success" },
						{ label: "Row height", value: "44 → 26 px" },
						{ label: "First screen JS", value: "+0.4 KB" },
						{ label: "Reviewer", value: "Momo" },
					],
				},
				{
					id: "steps",
					component: "Steps",
					items: [
						{ title: "Reproduce at 390 px", status: "done", time: "2 min" },
						{ title: "Tighten the rows", status: "done", detail: "Tokens only, no new sizes", time: "11 min" },
						{ title: "Run the checks", status: "active", detail: "214 of 260 tests" },
						{ title: "Capture Windows", status: "error", detail: "The runner went away" },
						{ title: "Merge", status: "pending" },
					],
				},
				{
					id: "shots",
					component: "Gallery",
					images: [
						{ url: BEFORE, caption: "Before" },
						{ url: AFTER, caption: "After, light" },
						{ url: DARK, caption: "After, dark" },
					],
				},
				{
					id: "strip",
					component: "Gallery",
					layout: "carousel",
					images: [
						{ url: AFTER, caption: "Light" },
						{ url: DARK, caption: "Dark" },
					],
				},
				{
					id: "tree",
					component: "FileTree",
					files: [
						{ path: "src/renderer/components/list/Row.tsx", status: "modified", note: "+12 −31" },
						{ path: "src/renderer/components/list/Row.test.tsx", status: "added", note: "+48" },
						{ path: "src/renderer/styles/list.css", status: "deleted", note: "−96" },
						{ path: "docs/design/list.md", status: "renamed" },
						{ path: "README.md" },
					],
				},
				{
					id: "more",
					component: "Accordion",
					items: [
						{ title: "Test output", child: "log", badge: "2 warnings", tone: "warning", open: true },
						{ title: "Why not a table", child: "why" },
					],
				},
				{ id: "log", component: "Code", language: "bash", code: "bunx vitest run src/renderer/components/list" },
				{ id: "why", component: "Text", text: "Rows open a session, which a table cell cannot say." },
			],
		},
	},
];
