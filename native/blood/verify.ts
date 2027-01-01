// Run with Bun from the repository root. Only the compiler and pilots get a private HOME.
import { deepStrictEqual, match } from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync } from "node:fs";
import { join } from "node:path";
import type { JSONReportSuite } from "@playwright/test/reporter";
import { parseWorktreeList } from "../../scripts/build-native";
import { biomeFiles } from "../../scripts/changed-scope";
import { type BrowserName, browsersNeeded, missingBrowsersNotice } from "../../scripts/e2e-browsers";
import { planShards } from "../../scripts/e2e-shard";
import { releaseSpecSeconds } from "../../scripts/e2e-shard-costs";
import { commandKind } from "../../scripts/lock-log";
import { workersFor } from "../../scripts/lock-slots";
import { parseSince, percentile, slotRows, summarize } from "../../scripts/lock-stats";
import { appTree, cpuTimeMs, detachedWorkers, parsePs, roleOf } from "../../scripts/session-footprint";
import { deal } from "../../scripts/shard-deal";
import { changedLines } from "../../scripts/watch-run";
import { workerBudget } from "../../scripts/worker-budget";
import { formatChatDuration } from "../../src/shared/chat/duration";
import { reasoningHeadline } from "../../src/shared/chat/reasoning-headline";
import { fillText } from "../../src/shared/fill-text";
import { isConflictStatus, stagedState } from "../../src/shared/git-status";
import { concreteModels, parseModelRestoreFailure } from "../../src/shared/model-restore";
import modelExamples from "../../src/shared/model-restore.cases.json";
import {
	isMomoWorktreeFolder,
	type ProjectOrigin,
	pathBaseName,
	projectDisplayName,
	worktreeFolderSlug,
	worktreeLabel,
} from "../../src/shared/project-origin";
import { changelogSummary } from "../../src/shared/release-summary";
import { holdPlaces, orderByManual, workspaceProjectOf } from "../../src/shared/sidebar-rows";
import { closeScopeKeys, PANE_VIEWS, type SplitLeaf, splitForPlacement } from "../../src/shared/split-layout";
import {
	DEFAULT_SYSTEM_THEMES,
	LEGACY_THEME_NAMES,
	migrateThemeName,
	systemThemeFor,
	THEME_NAMES,
	THEME_SETS,
} from "../../src/shared/theme-names";
import { hasMeasuredWindows, primaryWindow } from "../../src/shared/usage-overview";
import { compareVersions, isNewer, majorOf } from "../../src/shared/version";
import { worktreeBranchPrefix } from "../../src/shared/worktree-branch";
import { verifyAnswers } from "./answers";
import { verifyAvatars } from "./avatars";
import { verifyBindings } from "./bindings";
import { verifyBoard } from "./board";
import { verifyBotList } from "./botlist";
import { verifyChains } from "./chains";
import { verifyChords } from "./chords";
import { verifyColors } from "./colors";
import { verifyContracts } from "./contracts";
import { verifyDeltas } from "./deltas";
import { verifyDesktopNames } from "./desktopnames";
import { verifyFamilies } from "./families";
import { verifyFinder } from "./finder";
import { verifyFolders } from "./folders";
import { verifyFormats } from "./formats";
import { verifyGauges } from "./gauges";
import { verifyGraph } from "./graph";
import { verifyHistory } from "./history";
import { verifyHostColors } from "./hostcolors";
import { verifyInput } from "./input";
import { verifyKeystrokes } from "./keystrokes";
import { verifyLabels } from "./labels";
import { verifyLayouts } from "./layouts";
import { verifyMemlines } from "./memlines";
import { verifyMentions } from "./mentions";
import { verifyMeter } from "./meter";
import { verifyNews } from "./news";
import { verifyNotes } from "./notes";
import { verifyNotices } from "./notices";
import { verifyOrders } from "./orders";
import { verifyOverview } from "./overview";
import { verifyOwners } from "./owners";
import { verifyPalettes } from "./palettes";
import { verifyPanes } from "./panes";
import { verifyPasteEdits } from "./pasteedits";
import { verifyPastes } from "./pastes";
import { verifyPictures } from "./pictures";
import { verifyPools } from "./pools";
import { verifyPreferences } from "./preferences";
import { verifyPreflights, verifyReplay } from "./preflights";
import { verifyPreview } from "./preview";
import { verifyQuestions } from "./questions";
import { verifyReading } from "./reading";
import { verifyRegistry } from "./registry";
import { verifyRestarts } from "./restarts";
import { verifyRoleModels } from "./rolemodels";
import { verifyRooms } from "./rooms";
import { verifyRoutes } from "./routes";
import { verifyScopes } from "./scopes";
import { verifySearch } from "./search";
import { sequenceCases } from "./sequence";
import { verifySidebar } from "./sidebar";
import { verifySummaries } from "./summaries";
import { verifyTabs } from "./tabs";
import { verifyTermfiles } from "./termfiles";
import { verifyTerminal } from "./terminal";
import { verifyTiming } from "./timing";
import { verifyTitles } from "./titles";
import { usageEntry, verifyUsage } from "./usage";
import { verifyWorkers } from "./workers";

const local = join(import.meta.dir, ".local");
const scratch = process.env.MOMO_SCRATCH_DIR;
if (!scratch) throw new Error("Set MOMO_SCRATCH_DIR to a disposable directory");
const output = mkdtempSync(join(scratch, "pilots-"));
const home = join(local, "home");
mkdirSync(home, { recursive: true });
const options = {
	cwd: join(import.meta.dir, "pilots"),
	env: { ...process.env, HOME: home, USERPROFILE: home, TMPDIR: output, BLOOD_NO_VERDICT_CACHE: "1" },
};
const suffix = process.platform === "win32" ? ".exe" : "";
const blood = join(local, "0.0.28", `blood${suffix}`);

function compile(...args: string[]) {
	const result = execFileSync(blood, args, { ...options, encoding: "utf8" });
	console.log(result.trim());
	return result;
}

export type Compare = typeof compare;
function compare<T>(name: string, cases: T[], reference: (input: T, index: number) => unknown) {
	const binary = join(output, name + suffix);
	compile("build", `pilots.${name}.main`, "-o", binary);
	const actual = execFileSync(binary, [], { ...options, input: JSON.stringify(cases), encoding: "utf8" });
	deepStrictEqual(JSON.parse(actual), cases.map(reference));
	console.log(`${name} matched ${cases.length} cases`);
}

match(compile("--version"), /^blood 0\.0\.28\b/);
compile("check");
match(compile("lint"), /^ok: 0 lint findings\s*$/);
compile("test", "--engine", "native");

const budgets = [];
for (const cores of [1, 2, 4, 8, 15, 16, 64, 128]) {
	for (const total of [0, 1, 100, 24 * 1024 ** 3]) {
		for (const ratio of [0, 0.2499, 0.25, 0.39, 0.5625, 1, 1.1]) {
			budgets.push({ cores, free: total * ratio, total });
		}
	}
}
compare("worker_budget", budgets, ({ cores, free, total }) => workerBudget(cores, free, total));

const samples = [];
for (const length of [0, 1, 2, 3, 4, 10, 50, 100, 101, 257]) {
	const sorted = Array.from({ length }, (_, i) => i * 1.25);
	for (const p of [-10, 0, 0.01, 7, 14, 25, 49.99, 50, 50.01, 90, 99.9, 100, 101]) {
		samples.push({ sorted, p });
	}
}
samples.push({ sorted: [0, 2, 2, 2, 99], p: 75 });
compare("percentile", samples, ({ sorted, p }) => percentile(sorted, p));

const plans = [];
const names = ["z", "a", "한글", "\uE000", "🍑", "a/b", "a/B", "a", "é", "é"];
for (const total of [1, 2, 3, 5, 12]) {
	for (const length of [0, 1, 4, 10, 31, 100]) {
		for (const costs of [[0], [1], [8, 2, 5, 1, 0], [0.1, 0.2, 0.3]]) {
			const files = Array.from({ length }, (_, i) => ({
				file: names[i % names.length],
				seconds: costs[i % costs.length],
			}));
			plans.push({ files, total });
		}
	}
}
compare("shard_deal", plans, ({ files, total }) => deal(files, total));

const defaults = { time: "", command: "", kind: "other", cwd: "", exit: 0 } as const;
const logs = [];
for (const count of [0, 1, 2, 5, 10, 37, 260]) {
	for (const groups of [1, 2, 5, 17, 260]) {
		for (const tie of ["both", "wait", "neither"]) {
			logs.push(
				Array.from({ length: count }, (_, i) => ({
					key: `그룹-${groups - (i % groups)}`,
					waitedMs: tie === "neither" ? ((i * 13) % 23) / 10 : 0,
					heldMs: tie === "both" ? 1 : (i * 7) % 17,
				})),
			);
		}
	}
}
compare("lock_summary", logs, entries => {
	return summarize(
		entries.map(({ key, ...times }) => ({ ...defaults, owner: key, ...times })),
		entry => entry.owner,
	);
});

const releases = Array.from({ length: 128 }, (_, seed) =>
	Array.from({ length: 1 + (seed % 5) }, (_, run) =>
		Array.from({ length: (seed + run) % 4 }, (_, shard) => ({
			cases: Array.from({ length: 1 + ((seed + shard) % 5) }, (_, i) => {
				const file = ["alpha", "한글", "alpha", "sub/beta"][(seed + run + i) % 4];
				const name = `${shard % 2 ? "" : "e2e/"}${file}.e2e.ts › suite › ${i}`;
				const results = Array.from({ length: (i + run + seed) % 3 }, (_, retry) => ({
					duration: (seed + 1) * (retry + 1) + shard,
				}));
				return { name, test: { results } };
			}),
		})),
	),
);
compare("release_costs", releases, runs =>
	Array.from(releaseSpecSeconds(runs), ([file, seconds]) => ({ file, seconds })),
);

const windows = ["all", "ALL", "", "0", ".5h", "1.m", "1.1.1s", "한글", "９h", "1s\n", "9".repeat(310) + "d"];
for (const unit of ["s", "m", "h", "d"]) {
	for (const n of ["0", "00", "0.001", "1", "02.75", "3.14", "7", "30", "999", "12345.625"]) {
		const value = n + unit;
		windows.push(value, ` ${value}`, `${value} `, `-${value}`, `${n}e2${unit}`, value.toUpperCase());
	}
}
compare("since", windows, value => {
	try {
		const ms = parseSince(value);
		return { ms: Number.isFinite(ms) ? ms : null, error: null };
	} catch (error) {
		if (!(error instanceof Error)) throw error;
		return { ms: null, error: error.message };
	}
});

const kinds = ["build", "playwright", "vitest", "gate", "other"] as const;
const slots = [undefined, 0, 2, 10, 1, 2];
const snapshots = Array.from({ length: 144 }, (_, seed) => ({
	spanMs: (seed + 1) * 1.25,
	entries: Array.from({ length: seed % 43 }, (_, i) => ({
		kind: kinds[(seed + i) % kinds.length],
		slot: slots[(i + seed) % slots.length],
		heldMs: ((i * 17 + seed) % 101) / 10,
	})),
}));
compare("slot_rows", snapshots, ({ entries, spanMs }) =>
	slotRows(
		entries.map((entry, i) => ({ ...defaults, owner: "sample", waitedMs: i, ...entry })),
		spanMs,
	),
);

const suites = [];
for (const kind of ["vitest", "playwright", "build", "other"] as const) {
	for (const busy of [0, 1, 2, 3, 4, 7, 8, 19]) {
		for (const jobs of [1, 2, 3, 4, 8, 15, 16, 32]) {
			suites.push({ kind, busy, jobs });
		}
	}
}
compare("suite_workers", suites, ({ kind, busy, jobs }) => workersFor(kind, busy, jobs) ?? null);

const cpuTimes = ["", "bad", "1:xx", "1-00:00:00", "0.0005", "59.9995"];
for (const prefix of ["", "00:", "01:23:", "2-03:04:", "98-23:59:"]) {
	for (const seconds of ["00", "01", "09", "30", "59"]) {
		for (const fraction of ["", ".00", ".01", ".00049", ".0005", ".9995", ".99999"]) {
			cpuTimes.push(prefix + seconds + fraction);
		}
	}
}
compare("cpu_time", cpuTimes, text => {
	const ms = cpuTimeMs(text);
	return Number.isFinite(ms) ? ms : null;
});

const notes = ["", "## heading", "\n\n# heading\nbody", "-\nnext", "*\n**bold**", "- - nested"];
for (const newline of ["\n", "\r\n"]) {
	for (const heading of ["", "# v2\n\n", "  ## 3\nignored\n \n"]) {
		for (const marker of ["", "- ", "*\t", "-　", "-flag ", "\uFEFF**"]) {
			for (const body of ["Momo", "한글", "**bold**", "`foo`", "🍑\u00a0"]) {
				notes.push(`${heading}${marker}${body}\n second line\n\t\nignored`.replaceAll("\n", newline));
			}
		}
	}
}
compare("changelog", notes, changelogSummary);

const versions = [
	"1",
	"v1.0",
	"1.0.0+build.5",
	"1.0-rc",
	"1-rc.01",
	"1-rc.2",
	"1-rc.10",
	"1-rc.2.a",
	"1-rc.a",
	"1-0",
	"1-00",
	"1-0.a",
	"1-beta-1+test",
	"1-.",
	"1--",
	"1.2.3.4",
	"1.10",
	"1.9",
	"2024.02",
	"\uFEFFv1.0　",
	"",
	"1.0rc1",
	"main",
	" main ",
	"1+",
	"1..2",
	"1-rc+",
	"1.0+2+3",
	"v",
	"한글",
];
const pairs = versions.flatMap(latest => [...versions, null].map(installed => ({ latest, installed })));
compare("versions", pairs, ({ latest, installed }) => ({
	order: installed === null ? null : compareVersions(latest, installed),
	newer: isNewer(latest, installed),
	major: majorOf(latest),
}));

const messages: { template: string; params: Record<string, string | number> }[] = [];
const counts = [0, 1, 2, 1000, "1+", " 1 ", "1,204", "1'000", "1\u202f234", "1.0", "1e0", "0x01", "0한", "-1", ""];
for (const count of counts) {
	for (const template of [
		"{count} file{plural}, {tools} tool{toolsPlural}",
		"한글 {name} / {name} / {missing}",
		"{{name}} {} {a-b} {x_1} {unclosed",
		"{plural}{name}{toolsPlural}",
	]) {
		for (const override of [false, true]) {
			for (const tools of [1, "02", "0b1"]) {
				const params: Record<string, string | number> = { count, tools, name: "{count}$&", x_1: "🍑" };
				if (override) Object.assign(params, { plural: "!", toolsPlural: "" });
				messages.push({ template, params });
			}
		}
	}
}
const literals = messages.map(({ template, params }) => ({
	template,
	params: Object.fromEntries(Object.entries(params).map(([k, v]) => [k, String(v)])),
}));
compare("fill_text", literals, (_, i) => fillText(messages[i].template, messages[i].params));

const codes = [..." MTADRCU?!"];
const statuses = ["", ...codes, ...codes.flatMap(x => codes.map(y => x + y)), "M U", "🍑", "🍑U"];
compare("git_status", statuses, code => ({ conflict: isConflictStatus(code), staged: stagedState(code) }));

const rowKeys = ["one", "two", "three", "네", "🍑", "five", "six"];
const orders = Array.from({ length: 180 }, (_, seed) => ({
	items: Array.from({ length: seed % 21 }, (_, i) => ({
		key: rowKeys[(i + seed) % rowKeys.length],
		recency: ((seed * i) % 5) + seed / 10,
	})),
	pinned: rowKeys.filter((_, i) => (seed + i) % 3 === 0),
	manual: [...rowKeys.slice(0, seed % 8).reverse(), "absent", "two"],
}));
compare("manual_order", orders, ({ items, pinned, manual }) =>
	orderByManual(items, item => item.key, { pinned, manual, recency: item => item.recency }).map(item =>
		items.indexOf(item),
	),
);

const updates = Array.from({ length: 168 }, (_, seed) => {
	const rows = (length: number, step: number) =>
		Array.from({ length }, (_, i) => ({
			key: rowKeys[(seed + step * i) % rowKeys.length],
			label: `${seed}/${step}/${i}`,
			departed: false,
		}));
	return { shown: rows(seed % 11, 1), now: rows((seed * 5) % 13, 3), keep: seed % 2 === 0 };
});
compare("hold_places", updates, ({ shown, now, keep }) =>
	holdPlaces(
		shown,
		now,
		row => row.key,
		row => (keep ? { ...row, departed: true } : null),
	),
);

const panes = (tabId: string): SplitLeaf[] => [{ tabId }, ...PANE_VIEWS.map(view => ({ tabId, view }))];
const placements = [];
for (const side of ["left", "right", "top", "bottom"] as const) {
	for (const target of panes("하나")) {
		for (const next of [...panes("하나"), ...panes("two"), ...panes("🍑")]) {
			placements.push({ target, next, side });
		}
	}
}
compare("split_placement", placements, ({ target, next, side }) =>
	splitForPlacement(target.view ? target : target.tabId, next.view ? next : next.tabId, side),
);

// Minimal list-reporter fields read by planShards, with no test discovery.
const manifests = Array.from({ length: 160 }, (_, seed) => {
	const spec = (title: string, offset: number) => ({
		title,
		tests: Array.from({ length: (seed + offset) % 5 }, (_, i) => ({
			annotations: [{ type: (seed + i + offset) % 3 === 0 ? "skip" : "note" }],
		})),
	});
	const caption = ["Capture", "captures layout", "captured", "CAPTURE-", "capture_x", "일반"][seed % 6];
	const group = seed % 17 === 0 ? "bad › group" : `group ${seed % 7}`;
	const suites = [
		{
			file: "deep-audit.e2e.ts",
			title: "",
			specs: [spec(caption, 0), spec("single", 1)],
			suites: [
				{ title: group, specs: [spec("first", 2)], suites: [{ title: "inner", specs: [spec("capture", 3)] }] },
			],
		},
		{ file: seed % 31 === 0 ? "" : "other.e2e.ts", title: "", specs: [spec("other", 1), spec("extra", 4)] },
		{
			file: "all-skipped.e2e.ts",
			title: "",
			specs: [{ title: "empty", tests: [{ annotations: [{ type: "skip" }] }] }],
		},
	];
	const measured: Record<string, number> = {};
	if (seed % 2 === 0) measured["other.e2e.ts"] = seed / 9;
	if (seed % 3 === 0) measured[`deep-audit.e2e.ts › ${group}`] = 0;
	return { suites, measured, total: 1 + (seed % 6) };
});
compare("e2e_plan", manifests, ({ suites, total, measured }) => {
	try {
		return planShards(suites as JSONReportSuite[], total, measured);
	} catch (error) {
		if (
			!(error instanceof Error) ||
			!/^(Cannot select test title|Missing file for Playwright suite)/.test(error.message)
		)
			throw error;
		return null;
	}
});

const scopes = [];
for (const scope of ["left", "right", "others"] as const) {
	for (let size = 0; size <= 12; size++) {
		const order = Array.from({ length: size }, (_, i) => names[i % names.length]);
		for (const key of new Set(["absent", ...order])) scopes.push({ order, key, scope });
	}
}
compare("close_scope", scopes, ({ order, key, scope }) => closeScopeKeys(order, key, scope));

const spans = [];
for (const units of [
	undefined,
	{ s: "초", m: "분", h: "시간" },
	{ s: "", m: ":", h: "h" },
	{ s: " sec", m: " min", h: " hr" },
]) {
	for (const boundary of [0, 1, 60, 120, 3599, 3600, 86400, 3600000]) {
		for (const offset of [-1, -0.01, 0, 0.99, 1]) spans.push({ seconds: boundary + offset, units });
	}
	for (const seconds of [NaN, Infinity, -Infinity, Number.MAX_SAFE_INTEGER]) spans.push({ seconds, units });
}
compare("chat_duration", spans, ({ seconds, units }) => formatChatDuration(seconds, units));

const timings = [];
for (const live of [false, true]) {
	for (const startTime of [-86400000, -1, 0, 0.5, 1000, 1735689600000]) {
		timings.push({ live, startTime }, { live, endTime: startTime });
		for (const ms of [-1, 0, 0.5, 999, 1000, 1999, 2000, 59999, 60000, 3599999, 3600000, 90001000]) {
			timings.push({ live, startTime, endTime: startTime + ms });
		}
	}
	timings.push({ live });
}
compare("reasoning_headline", timings, reasoningHeadline);

const prefixes = new Set<string>();
for (const stem of [
	"",
	"team",
	"-bad",
	".hidden",
	"a.lock",
	"v1.2",
	"a..b",
	"a//b",
	"x y",
	"a:b",
	"팀",
	"x".repeat(39),
	"x".repeat(40),
]) {
	for (const end of ["", "/", "-", "_", "/sub/", "/.hidden-", "/x.lock/"]) {
		const raw = stem + end;
		prefixes.add(raw);
		prefixes.add(`\uFEFF\t${raw}\u3000`);
		prefixes.add(`team/${raw}`);
	}
}
compare("branch_prefix", [...prefixes], worktreeBranchPrefix);

const lookups = [];
for (const root of [
	"/momo/workspaces",
	"/u/Momo/Workspaces",
	"C:/MOMO/workspaces",
	"\\\\host\\Momo\\Workspaces",
	"momo/workspaces",
]) {
	for (const repo of [
		"app",
		"app-123abcd",
		"app-fffffff",
		"app-ggggggg",
		"App-123abcd",
		"app-123ABCd",
		"app-123abc",
		"app-01234567",
		"모모-123abcd",
		"",
	]) {
		for (const tail of ["tab", "tab/", "tab//", "tab/child", ""]) {
			const cwd = `${root}/${repo}/${tail}`;
			for (const projects of [
				["a/app/", "b/모모"],
				["a/app", "b/app"],
				["app", "x\\app-123abcd"],
				["a/app", "a/app-123abcd", "b/app-123abcd"],
			]) {
				lookups.push({ cwd, projects });
			}
		}
	}
}
compare("workspace_project", lookups, ({ cwd, projects }) => workspaceProjectOf(cwd, projects) ?? null);

const listings = ["", "\0", "\0\0"];
for (const path of ["", "one two", "tabs\there", "한글\n🍑", "C:\\demo", " end "]) {
	for (const attribute of ["bare", "barely", "prunable", "prunable missing", "detached", "locked", ""]) {
		const entry = `worktree ${path}\0HEAD abc\0${attribute}`;
		listings.push(entry, `\0${entry}\0\0`, `invalid\0\0${entry}\0\0worktree last`, `${entry}\0\0${entry}`);
	}
}
compare("worktree_list", listings, parseWorktreeList);

const folders = ["", "/", "\\\\"];
for (const root of ["", "/example/", "/momo/workspaces/demo/", "D:\\MOMO\\Workspaces\\Demo\\"]) {
	for (const slug of ["", "item", "🍑", "two-words", "one\ntwo", "a\u2028b", "gui-x-123abcd"]) {
		for (const suffix of ["", "012abcd", "123ABCd", "000000", "deadbeef", "fffffff"]) {
			folders.push(`${root}gui-${slug}-${suffix}`, `${root}gui-${slug}-${suffix}///`);
		}
	}
}
compare("worktree_folder", folders, path => ({
	name: pathBaseName(path),
	slug: worktreeFolderSlug(path),
	recognized: isMomoWorktreeFolder(path),
}));

const labels = [];
const trees: ProjectOrigin["worktree"][] = [null];
for (const kind of ["agent", "other"] as const) {
	for (const branch of [null, "", "dev/topic", "  keep  "]) {
		for (const slug of ["", "demo"]) trees.push({ kind, branch, slug });
	}
}
for (const worktree of trees) {
	for (const title of [null, "", " \t", "\uFEFF한글\u3000", "🍑 study", "a\nb"]) {
		for (const agent of ["병렬 작업", ""]) labels.push({ project: "Momo", worktree, title, agent, fallback: "base" });
	}
}
compare("project_label", labels, ({ project, worktree, title, agent, fallback }) => {
	const origin = { project, root: "demo", worktree };
	return { label: worktreeLabel(origin, agent, title), display: projectDisplayName(origin, fallback, agent, title) };
});

const themeIds = [
	...THEME_NAMES,
	...Object.keys(LEGACY_THEME_NAMES),
	"system",
	"",
	"Dark",
	"toString",
	"__proto__",
	null,
];
const catalog = {
	sets: THEME_SETS.map(({ light, dark }) => ({ light, dark })),
	legacy: LEGACY_THEME_NAMES,
	defaults: DEFAULT_SYSTEM_THEMES,
};
const themePairs = themeIds.flatMap(light => themeIds.map(dark => ({ ...catalog, light, dark })));
compare("theme_pair", themePairs, ({ light, dark }) => ({
	light: { selection: migrateThemeName(light), resolved: systemThemeFor("light", light) },
	dark: { selection: migrateThemeName(dark), resolved: systemThemeFor("dark", dark) },
}));

const psSamples = [];
for (const gap of [" ", "\t", "  ", "\u3000"]) {
	for (const clock of ["0", "00:01.50", "01:23:45", "1-01:02:03.04", "59.9995", "bad", ""]) {
		for (const command of ["", "demo", "한글  🍑", "cmd\t--flag ", "name\r", "line\u2028break"]) {
			const line = ["", "002", "1", "4096", clock, command].join(gap);
			psSamples.push(`PID PPID RSS TIME COMMAND\n${line}\n3 2 0 0.01 last\n`, `1 -1 0 2 x\n${line}`);
		}
	}
}
compare("ps_rows", psSamples, sample =>
	parsePs(sample).map(row => ({ ...row, cpuMs: Number.isFinite(row.cpuMs) ? row.cpuMs : null })),
);

const failureTexts = [];
const marker = "Could not restore model ";
for (const lead of ["", "error: ", `${marker}{id}\n`, `${marker}first/id\n`, "한글\n"]) {
	for (const token of ["v/model", "a_b+c.d:beta", "x/@id-1", "...", "", "모델", "{name}", "@default"]) {
		for (const tail of ["", ".:.", " retry", "!more", "\nnext"]) failureTexts.push(lead + marker + token + tail);
	}
}
compare("model_failure", failureTexts, parseModelRestoreFailure);

const modelLists = [];
for (const id of [
	...modelExamples.concrete,
	...modelExamples.placeholders,
	"  v/a  ",
	"Default (x) (y)",
	"기본\t모델 (추천)",
]) {
	for (const name of [
		undefined,
		"",
		" ",
		"real",
		"기본값",
		"@Default",
		"default\nmodel",
		"v/default",
		"Default (v2) Pro",
	]) {
		const row = name === undefined ? { id } : { id, name };
		modelLists.push([row], [{ id: "first" }, row, { id: "@default" }, row, { id: "last" }]);
	}
}
compare("model_catalog", modelLists, concreteModels);

const usageRows = [];
for (const primary of [null, "5h", "7d", "model", "missing"]) {
	for (let size = 0; size <= 6; size++) {
		for (let mask = 0; mask < 1 << size; mask++) {
			const windows = Array.from({ length: size }, (_, i) => ({
				id: ["5h", "7d", "model"][i % 3],
				...(mask & (1 << i) ? { used: i / 4 } : {}),
			}));
			usageRows.push({ windows, primary });
		}
	}
}
compare("usage_window", usageRows, ({ windows, primary }) => {
	const entry = usageEntry({ state: { state: "ok" }, windows, primary: primary ?? undefined });
	const chosen = primaryWindow(entry);
	return { index: chosen ? entry.windows.indexOf(chosen) : null, measured: hasMeasuredWindows(entry) };
});

const roleTokens = [
	"",
	"--type=renderer",
	"--type=gpu-process",
	"--type=utility",
	"stock-helper/host",
	"stats-host",
	"mcp-hub",
	"ai-memory",
	"--mode rpc-ui",
	"--mode rpc-ui_more",
	"--mode rpc-ui한글",
	"__omp_worker",
	"--mode rpc-ui9",
];
const roleInputs = [];
for (const root of [2, 3]) {
	for (const a of roleTokens) {
		for (const b of roleTokens) {
			roleInputs.push({ root, process: { pid: 2, ppid: 1, command: `${a} ${b}` } });
		}
	}
}
compare("process_role", roleInputs, ({ root, process }) => roleOf({ ...process, cpuMs: 0, rssBytes: 0 }, root));

const processSamples = [];
for (const root of [1, 2, 3, 99]) {
	for (let seed = 0; seed < 48; seed++) {
		const now = Array.from({ length: 3 + (seed % 13) }, (_, i) => ({
			pid: i + 1,
			ppid: i === 0 ? 0 : seed % 3 === 0 ? i : 1 + (seed % i),
			command: ["--mode rpc-ui", "__omp_worker", "child", "--type=renderer", "__omp_worker --mode rpc-ui"][
				(seed + i) % 5
			],
		}));
		if (seed % 2) now.reverse();
		processSamples.push({ root, before: [2, 4, 7], now });
	}
}
compare("process_tree", processSamples, ({ root, before, now }) => {
	const sample = { at: 2, procs: now.map(p => ({ ...p, rssBytes: 0, cpuMs: 0 })) };
	const previous = { at: 1, procs: sample.procs.filter(p => before.includes(p.pid)) };
	const detached = detachedWorkers(previous, sample);
	const rows = appTree(sample, root, detached).procs.map(({ rssBytes: _rss, cpuMs: _cpu, ...row }) => row);
	return { detached: [...detached], rows };
});

const jobSnapshots = [];
for (const status of ["queued", "in_progress", "completed", "waiting"]) {
	for (const conclusion of ["", "success", "failure", "skipped", "timed_out"]) {
		for (const prior of [undefined, "queued", "in_progress", "completed", "success", "failure"]) {
			const previous = prior === undefined ? {} : { build: prior };
			const job = { name: "build", status, conclusion };
			jobSnapshots.push(
				{ previous, jobs: [job] },
				{ previous, jobs: [job, { ...job, name: "검사 (1/2)" }, { ...job, status: "completed" }] },
			);
		}
	}
}
compare("job_changes", jobSnapshots, ({ previous, jobs }) =>
	changedLines(
		new Map(Object.entries(previous)),
		jobs.map((job, databaseId) => ({
			...job,
			databaseId,
			startedAt: "",
			completedAt: "",
			steps: [],
		})),
	),
);

const commandParts = [
	"gate",
	"gate.ts",
	"check:changed",
	"check-changed",
	"playwright",
	"test:e2e",
	"vitest",
	"run test",
	"run test:platform",
	"electron-vite",
	"electron-builder",
	"run build",
	"run package",
	"run  test",
	"other",
];
const commands = new Set<string>();
for (const part of commandParts) {
	for (const lead of ["", "/", "x", "-", "한", "\t", "bun "]) {
		for (const end of ["", " more", "_", "\u3000", ":extra"]) commands.add(lead + part + end);
	}
	for (const other of commandParts) commands.add(`${part} ${other}`);
}
compare("command_kind", [...commands], commandKind);

const fileLists: string[][] = [[]];
for (const dir of [
	"",
	"src/",
	"src/nested/",
	"e2e/",
	"resources/",
	"scripts/",
	"scripts-old/",
	"docs/",
	"./src/",
	"docs\\",
	"/",
]) {
	for (const ext of [
		"js",
		"jsx",
		"ts",
		"tsx",
		"cjs",
		"cjsx",
		"cts",
		"ctsx",
		"mjs",
		"mjsx",
		"mts",
		"mtsx",
		"json",
		"jsonc",
		"css",
		"md",
		"TS",
		"scss",
		"ts.bak",
		"",
	]) {
		const path = `${dir}한글.${ext}`;
		fileLists.push([path, "root.json", "docs/skipped.ts", path, "src/end.css"]);
	}
}
compare("biome_files", fileLists, biomeFiles);

const specSources = [];
for (const gap of ["", " ", "\n\t", "\u3000"]) {
	for (const part of [
		"webkit",
		"chromium as browser",
		"firefox\tas\nf",
		"type webkit",
		"webkit2",
		"webkit, firefox, chromium",
		"test, expect",
		"firefox as",
	]) {
		for (const source of ["'@playwright/test'", '"@playwright/test"', "'./test'", "'@playwright/test-extra'"]) {
			const statement = `import${gap}{${gap}${part},${gap}}${gap}from${gap}${source}`;
			specSources.push(
				statement,
				`${statement};\nimport { type Browser, chromium, chromium } from '@playwright/test'`,
			);
		}
	}
}
compare("browser_imports", specSources, browsersNeeded);

const browserNotices = [];
const browserNames: BrowserName[] = ["webkit", "chromium", "firefox"];
const subset = (mask: number) => browserNames.filter((_, index) => mask & (1 << index));
for (let mask = 0; mask < 8; mask++) {
	for (let used = 0; used < 8; used++) {
		const imports = { "a.ts": subset(used), "검사 2.ts": subset(7 - used) };
		for (const specs of [[], ["a.ts"], ["검사 2.ts", "unknown", "a.ts"], ["a.ts", "a.ts", "검사 2.ts"]]) {
			browserNotices.push({ specs, imports, missing: subset(mask) });
		}
	}
}
compare("browser_notice", browserNotices, ({ specs, imports, missing }) =>
	missingBrowsersNotice(specs, new Map(Object.entries(imports)), missing),
);

verifyLayouts(compare);
verifyMemlines(compare);
verifyMentions(compare);
verifyMeter(compare);
verifyOrders(compare);
verifyOwners(compare);
verifyPalettes(compare);
verifyPanes(compare);
verifyPastes(compare);
verifyPasteEdits(compare);
verifyGraph(compare);
verifyGauges(compare);
verifyHistory(compare);
verifyHostColors(compare);
verifyInput(compare);
verifyKeystrokes(compare);
verifyLabels(compare);
verifyPictures(compare);
verifyDeltas(compare);
verifyDesktopNames(compare);
verifyFamilies(compare);
verifyFinder(compare);
verifyFolders(compare);
verifyPools(compare);
verifyPreferences(compare);
verifyPreflights(compare);
await verifyReplay(output, suffix);
verifyPreview(compare);
verifyNews(compare);
verifyNotes(compare);
verifyNotices(compare);
verifyQuestions(compare);
verifyReading(compare);
verifyRegistry(compare);
verifyRestarts(compare);
verifyRoleModels(compare);
verifyRooms(compare);
verifyRoutes(compare);
verifyScopes(compare);
verifySearch(compare);
verifySidebar(compare);
verifySummaries(compare);
verifyTabs(compare);
verifyTermfiles(compare);
verifyTerminal(compare);
verifyTiming(compare);
verifyTitles(compare);
verifyUsage(compare);
verifyWorkers(compare);
verifyAnswers(compare);
verifyAvatars(compare);
verifyBindings(compare);
verifyBoard(compare);
verifyBotList(compare);
verifyChains(compare);
verifyChords(compare);
verifyColors(compare);
verifyContracts(compare);
await verifyFormats(compare);
const sequence = await sequenceCases(output);
compare("sequence", sequence.cases, (_, i) => sequence.expected[i]);
await verifyOverview(compare);
