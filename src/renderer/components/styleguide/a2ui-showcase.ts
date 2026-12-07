/**
 * The style guide's A2UI sample: one release summary that uses every display component of Momo's catalog (Badge,
 * Progress, Stat, Table, Code, Callout) with a Card, Tabs and Buttons, as an agent would send it.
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
				{ id: "s_time", component: "Stat", label: "Build", value: "48 s", caption: "Mac mini, cold cache" },
				{ id: "bars", component: "Column", children: ["p_rollout", "p_review"] },
				{ id: "p_rollout", component: "Progress", label: "Rollout", value: { "@path": "/rollout" } },
				{ id: "p_review", component: "Progress", label: "Review", value: 3, max: 4, tone: "success" },
				{
					id: "tabs",
					component: "Tabs",
					tabs: [
						{ title: "Checks", child: "checks" },
						{ title: "Command", child: "command" },
					],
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
					code: "bun run build && bun run check:bundle\nbunx vitest run src/renderer/lib/a2ui/",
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
