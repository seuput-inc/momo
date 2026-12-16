import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { readStyles } from "./stylesheet-test-source";

// A finger needs 44 px of hit area, a phone UI needs dense visuals: controls keep their desktop size and type
// steps, and `html[data-input="touch"]` in mobile.css only adds an invisible ::after that reaches
// `--sc-touch-target`. The web build never reaches the desktop rules (they stay byte for byte).
const read = (relative: string): string => readFileSync(new URL(relative, import.meta.url), "utf8");
const css = readStyles("mobile", "components", "work-board", "sidebar", "composer", "work-card");
const rule = (selector: string): string => {
	const start = css.indexOf(`\n${selector} {`);
	if (start < 0) return "";
	return css.slice(start, css.indexOf("}", start));
};
const touchRoot = rule('html[data-input="touch"]');

// The 32 px floor every standalone icon button gets on touch (mobile.css, the last sheet to load).
const ICON_FLOOR = 'html[data-input="touch"] [data-icon-button]:where(:not([data-icon-size="inline"]))';

/** A selector's weight as [ids, classes and attributes, elements]; `:where()` weighs nothing, `:is()`/`:not()` their heaviest argument. */
function specificity(selector: string): [number, number, number] {
	const weight: [number, number, number] = [0, 0, 0];
	const heaviest = (list: string): [number, number, number] =>
		splitSelectors(list)
			.map(specificity)
			.sort((a, b) => b[0] - a[0] || b[1] - a[1] || b[2] - a[2])[0] ?? [0, 0, 0];
	for (let at = 0; at < selector.length; ) {
		const rest = selector.slice(at);
		const functional = /^:(where|is|not|has)\(/.exec(rest);
		if (functional) {
			let depth = 0;
			let end = functional[0].length - 1;
			do {
				if (rest[end] === "(") depth++;
				if (rest[end] === ")") depth--;
				end++;
			} while (depth > 0);
			if (functional[1] !== "where") {
				const inner = heaviest(rest.slice(functional[0].length, end - 1));
				for (const index of [0, 1, 2] as const) weight[index] += inner[index];
			}
			at += end;
			continue;
		}
		const simple =
			/^#[\w-]+/.exec(rest) ??
			/^\.[\w-]+/.exec(rest) ??
			/^\[[^\]]*\]/.exec(rest) ??
			/^::?[\w-]+/.exec(rest) ??
			/^[a-zA-Z][\w-]*/.exec(rest);
		if (!simple) {
			at++;
			continue;
		}
		const token = simple[0];
		if (token.startsWith("#")) weight[0]++;
		else if (token.startsWith("::") || /^[a-zA-Z]/.test(token)) weight[2]++;
		else weight[1]++;
		at += token.length;
	}
	return weight;
}

function splitSelectors(list: string): string[] {
	const parts: string[] = [];
	let depth = 0;
	let current = "";
	for (const char of list) {
		if (char === "(" || char === "[") depth++;
		if (char === ")" || char === "]") depth--;
		if (char === "," && depth === 0) {
			parts.push(current.trim());
			current = "";
		} else current += char;
	}
	return [...parts, current.trim()].filter(Boolean);
}

const outweighs = (a: string, b: string): boolean => {
	const [x, y] = [specificity(a), specificity(b)];
	return (x[0] - y[0] || x[1] - y[1] || x[2] - y[2]) > 0;
};

describe("the touch icon-button floor", () => {
	it("keeps a bot's status icon and number together when a touch fold or large text leaves less room", () => {
		const icon = rule(".omp-sidebar-bot-counts .bot-item-mark");
		expect(icon).toContain("flex-shrink: 0");
		expect(icon).toContain("min-width: var(--sc-icon-glyph-fill)");
		expect(rule(".omp-sidebar-bot-counts")).toContain("flex-wrap: wrap");
		expect(rule(".omp-sidebar-bot-counts > span")).toContain("flex: none");
	});

	it("weighs less than every touch rule that sizes an icon button in its place, whatever the load order", () => {
		// mobile.css loads after components.css (main.tsx), so a tie goes to the floor: the composer toolbar's 40 px
		// and the queue rows' 42 px never applied, and the old Workflow button needed a heavier selector for its 44 (#118).
		expect(specificity(ICON_FLOOR)).toEqual([0, 2, 1]);
		expect(specificity('html[data-input="touch"] [data-icon-button]:not([data-icon-size="inline"])')).toEqual([
			0, 3, 1,
		]);
		const sheets = readStyles("components", "work-board", "sidebar");
		const placed = [...sheets.matchAll(/^(html\[data-(?:input|shell)=[^{}]*) \{([^{}]*)\}/gm)].filter(
			([, selector, body]) =>
				/\[data-icon-button\]|\.omp-work-copy|\.omp-work-board-action|\.omp-work-board-row > button|\.omp-sidebar-project-menu|\.omp-sidebar-bot-fold|\[data-sidebar-group-new\]/.test(
					selector,
				) && /(?:min-(?:width|height|inline-size|block-size)|--hit-gap-[xy]):/.test(body),
		);
		expect(placed.length).toBeGreaterThan(6);
		for (const [, selectors] of placed)
			for (const selector of splitSelectors(selectors.replace(/\s+/g, " ")))
				expect(outweighs(selector, ICON_FLOOR), selector).toBe(true);
		expect(rule('html[data-input="touch"] .omp-sidebar-bot-row .omp-sidebar-bot-fold')).toMatch(
			/--hit-gap-x:\s*0px;\s*--hit-gap-y:\s*0px/,
		);
	});

	it("leaves the phone's 44 px toolbar squares after the 40 px every touch screen gets", () => {
		const composer = readStyles("composer");
		const touch = composer.indexOf(
			'\nhtml[data-input="touch"] .omp-composer-toolbar :is([data-icon-button], .omp-context-usage-trigger) {',
		);
		const phone = composer.indexOf(
			'\nhtml[data-shell="phone"] .omp-composer-toolbar :is(.omp-context-usage-trigger, [data-run-settings-trigger]) {',
		);
		expect(touch).toBeGreaterThan(-1);
		expect(phone).toBeGreaterThan(touch);
		// The tablet's context ring is a 40 px square like the buttons beside it: at its 28 px it reached 32 (#120).
		expect(
			rule('html[data-input="touch"] .omp-composer-toolbar :is([data-icon-button], .omp-context-usage-trigger)'),
		).toMatch(/min-inline-size:\s*40px;\s*min-block-size:\s*40px/);
		// Queue row actions are 36 px squares inside the 44 px row (4 px padding each way), 8 px apart: each reaches 44
		// under the floor's full reach and meets its neighbour's edge, never overlapping (42×32 before, #120).
		expect(rule('html[data-input="touch"] .composer-queue-entry [data-icon-button]')).toMatch(
			/min-inline-size:\s*36px;\s*min-block-size:\s*36px/,
		);
		expect(rule('html[data-input="touch"] .composer-queue-entry [data-queue-row-actions]')).toMatch(/gap:\s*8px/);
		expect(rule('html[data-input="touch"] .composer-queue-entry')).toMatch(/min-height:\s*2\.75rem/);
		expect(read("../components/layout/composer/ComposerQueue.tsx")).toMatch(/py-1 [^"]*composer-queue-entry/);
		expect(read("../components/layout/composer/ComposerQueue.tsx")).toContain("data-queue-row-actions");
		// No rule needs an extra attribute to out-weigh the floor any more.
		expect(composer).not.toContain("[data-orchestration-trigger][data-icon-button]");
	});
});

describe("touch targets and type", () => {
	it("uses one control and type scale and a 32 px standalone icon surface on touch", () => {
		const phone = readStyles("mobile", "composer", "sidebar", "settings");
		expect(phone).not.toMatch(
			/html\[data-(?:input|shell)=[^{}]*\{[^{}]*--sc-(?:control-(?:sm|md|lg)|hit-min|icon-lg|font-(?:xs|sm)|button-(?:sm|md|lg))\s*:/,
		);
		const tokens = read("./tokens.css");
		for (const [name, size] of [
			["xs", 12],
			["sm", 13],
			["md", 14],
		]) {
			expect(tokens).toContain(`--sc-font-${name}: calc(var(--gui-font-size, 15px) * ${size} / 15)`);
		}
		expect(rule(ICON_FLOOR)).toMatch(/min-inline-size: 32px;\s*min-block-size: 32px/);
		expect(touchRoot).toContain("--sc-touch-target: 44px");
		expect(
			rule(
				'html[data-input="touch"] :is(input:not([type="checkbox"], [type="radio"], [type="range"]), textarea, select)',
			),
		).toContain("font-size: 16px");
	});

	it("names the 44 px hit area and dense rows as tokens", () => {
		expect(touchRoot).toMatch(/--sc-touch-target:\s*44px/);
		expect(touchRoot).toMatch(/--sc-row-touch:\s*40px/);
		expect(touchRoot).toMatch(/--sc-row-action:\s*44px/);
	});

	it("reaches the hit area with an invisible ::after on switches, chips, ⋯, icon buttons, tabs and checkboxes", () => {
		const hit = css.slice(css.indexOf("@layer base {"));
		expect(hit).toMatch(/\[role="switch"\]/);
		expect(hit).toMatch(/\[data-setting-info\]/);
		expect(hit).toMatch(/\[data-check-label\]/);
		expect(hit).toMatch(/::after\s*\{\s*content: "";\s*position: absolute;/);
		expect(hit).toMatch(
			/inset-block:\s*max\(\s*min\(0px, calc\(\(100% - var\(--sc-touch-target\)\) \/ 2\)\),\s*calc\(var\(--hit-gap-y, 200vmax\) \/ -2\)\s*\)/,
		);
		expect(hit).toMatch(
			/inset-inline:\s*max\(\s*min\(0px, calc\(\(100% - var\(--sc-touch-target\)\) \/ 2\)\),\s*calc\(var\(--hit-gap-x, 200vmax\) \/ -2\)\s*\)/,
		);
		// It sits in the base layer so an element's own ::after or a positioning utility still wins.
		expect(hit.startsWith("@layer base {")).toBe(true);
	});

	it("makes no visible size 44 px: no switch width, chip height, bar button or checkbox label minimum", () => {
		expect(css).not.toMatch(/\[role="switch"\]\s*\{[^}]*min-width/);
		expect(css).not.toMatch(/html\[data-input="touch"\] \.omp-live-work-chip\s*\{[^}]*(height|width)/);
		expect(css).not.toMatch(/\[data-setting-info\]\s*\{[^}]*min-(width|height)/);
		expect(css).not.toMatch(/html\[data-input="touch"\]\s+\[data-check-label\]\s*\{[^}]*min-height/);
		expect(css).not.toMatch(/:is\(\.omp-topbar[^{]*button\s*\{/);
		expect(css).not.toMatch(/min-height:\s*(48|52|56)px/);
	});

	it("keeps the dock toggle and the jump-to-latest pill at their desktop size", () => {
		expect(read("../components/chat/dock/DockCard.tsx")).not.toContain("data-input=touch");
		expect(read("../components/chat/ChatStream.tsx")).not.toContain("data-input=touch");
	});

	it("gives each changed file a checkbox in a label that the hit area reaches", () => {
		const source = read("../components/panels/RepositoryChanges.tsx");
		expect(source).toMatch(
			/<label\b(?=[^>]*data-check-label)[^>]*h-\(--sc-hit-min\)[^>]*>\s*<Checkbox\s+aria-checked/,
		);
	});
});

describe("the prompt card on touch", () => {
	it("keeps the answers, the step tabs and Add a note one dense row each, and each carries its hook", () => {
		expect(
			rule('html[data-input="touch"] :is([data-choice-list] > button, [data-ask-step], [data-ask-note])'),
		).toMatch(/min-height:\s*var\(--sc-row-touch\)/);
		expect(read("../components/common/ChoiceList.tsx")).toContain("data-choice-list");
		const ask = read("../components/dialogs/prompt/QuestionCard.tsx");
		expect(ask).toContain('"data-ask-step": index');
		expect(ask).toContain("data-ask-note");
	});
});

describe("rows and bars on touch", () => {
	it("a phone's bar and the rows a thumb taps one after another are dense (40 px)", () => {
		// Every bar, the phone's included, is the shell's one 36 px line.
		expect(read("./tokens.css")).toMatch(/--sc-topbar-h:\s*36px/);
		for (const row of [
			'\\[role="menuitem"\\]',
			"\\.omp-session-sidebar :is\\(\\[data-workspace-group\\]",
			"\\[data-destination\\]",
			"\\.omp-list-row",
			"\\.settings-field-row",
		]) {
			expect(css).toMatch(new RegExp(`${row}[^{]*\\{\\s*min-height:\\s*var\\(--sc-row-touch\\)`));
		}
	});

	it("a field, which cannot carry the hit area, is drawn 36 px high", () => {
		expect(css).toMatch(/\[type="hidden"\]\), select\) \{\s*min-height:\s*36px/);
	});
});

describe("a session's family rows (sidebar subagents and opened sessions)", () => {
	it("is one 28 px line on a desktop, --sc-row-touch (36 px on a phone) under a finger, and bounds its hit areas", () => {
		expect(read("./sidebar.css")).toMatch(/\.omp-session-sidebar \.omp-family-row \{\s*min-height:\s*28px/);
		expect(css).toMatch(
			/\.omp-session-sidebar :is\([^{]*\.omp-family-row[^{]*\{\s*min-height:\s*var\(--sc-row-touch\)/,
		);
		expect(rule('html[data-shell="phone"]')).toMatch(/--sc-row-touch:\s*36px/);
		const bound = rule("html[data-shell] .omp-session-sidebar :is([data-sidebar-family], .omp-family-chip)");
		expect(bound).toMatch(/--hit-gap-x:\s*4px/);
		expect(bound).toMatch(/--hit-gap-y:\s*0px/);
		// The row is one flex line: no description under the title.
		const row = read("../components/layout/sidebar/SidebarFamilyRow.tsx");
		expect(row).toContain("flex w-full items-center");
		expect(row).not.toContain("description");
	});
});

describe("hit areas that fill the room they have", () => {
	it("leaves a compact settings row unbounded: its 44 px reach ends at the row's own edge", () => {
		// The 36 px field row between 4 px paddings is a 44 px pitch; only a stacked row (glyph over control) is bounded.
		expect(rule('html[data-shell="phone"] .settings-content :is([data-setting-row], .settings-field-row)')).toMatch(
			/--hit-gap-y:\s*8px/,
		);
		expect(rule('html[data-shell="phone"] .settings-content .settings-field-row-compact')).toMatch(
			/--hit-gap-y:\s*initial/,
		);
		expect(rule('html[data-shell="phone"]')).toMatch(/--sc-row-touch:\s*36px/);
		// The pitch is the touch padding's: a mouse row may be denser, and has no 44 px reach (data-input="touch" only).
		expect(read("../components/common/SettingRow.tsx")).toContain("min-h-10 py-1");
	});

	it("lets a terminal key reach through the bar's padding, which its scroller holds so the reach is not clipped", () => {
		// A key's ::after starts inside its 1 px border: 10 px apart and bounded at 10, it fills the bar's height and
		// reaches 36 across an arrow (4 px apart and bounded at 8 left the keys 34 high and the arrows 30 wide).
		const bound = rule("html[data-shell] [data-terminal-keybar],\nhtml[data-shell] [data-terminal-keys]");
		expect(bound).toMatch(/column-gap:\s*10px/);
		expect(bound).toMatch(/--hit-gap-x:\s*10px/);
		expect(bound).toMatch(/--hit-gap-y:\s*10px/);
		// The phone's tab bar under it keeps its reach inside its own 40 px buttons, leaving the keys their bottom edge.
		expect(rule('html[data-shell="phone"] .omp-panel-tabbar > button')).toMatch(/--hit-gap-y:\s*0px/);
		const bar = read("../components/panels/TerminalKeyBar.tsx");
		expect(bar).toContain('bg-(--sc-surface-sidebar) px-2"');
		expect(bar).toContain("overflow-x-auto py-1");
	});
});

describe("controls close enough to take each other's taps", () => {
	// Found by the responsive audit at 390 (stolen-tap): each one's 44 px reach covered its neighbour's.
	const declares = (relative: string, ...bounds: string[]) => {
		const source = read(relative);
		for (const bound of bounds) expect(source, `${relative} declares ${bound}`).toContain(bound);
	};

	it("keeps the flush children-at-work rows inside their own row", () => {
		expect(readStyles("components")).toMatch(
			/:where\(html\[data-input="touch"\]\) \.omp-children-at-work > ul \{\s*--hit-gap-y:\s*0px/,
		);
	});

	it("gives each 28 px rail button the rail's whole 40 px across and a 36 px reach down its 10 px gaps", () => {
		const sidebar = read("./sidebar.css");
		const block = (selector: string) =>
			sidebar.slice(sidebar.indexOf(`${selector} {`), sidebar.indexOf("}", sidebar.indexOf(`${selector} {`)));
		const group = block(".omp-app-rail-group");
		// No bound across: the 44 px reach, cut by the toolbar at the rail's edges (e2e/sidebar-nav-grid.e2e.ts hit-tests it).
		expect(group).not.toMatch(/--hit-gap-x/);
		const gapY = Number(/--hit-gap-y:\s*(\d+)px/.exec(group)?.[1]);
		expect(28 + gapY).toBeGreaterThanOrEqual(36);
		const rail = block(".omp-app-rail");
		expect(rail).toMatch(/--sc-rail-w: 40px/);
		// The rail's edge is drawn inside its width: a border on the rail would take the toolbar's, and so the reach's,
		// last pixel. It is a border on a pseudo-element that takes no touches, which forced colours keep (a shadow they drop).
		expect(rail).not.toMatch(/border(-right)?:/);
		expect(rail).toMatch(/z-index: 1/);
		const edge = block(".omp-app-rail::after");
		expect(edge).toMatch(/border-right: var\(--sc-hairline\) solid var\(--sc-line\)/);
		expect(edge).toMatch(/pointer-events: none/);
	});

	it("bounds a segmented tab bar to its 2 px gap, which Tabs marks", () => {
		expect(rule('html[data-input="touch"] [role="tablist"][data-segmented]')).toMatch(/--hit-gap-x:\s*2px/);
		declares("../components/common/Tabs.tsx", "data-segmented={segmented || undefined}");
	});

	it("gives a Run sheet choice row's (i) room for a 36 px reach beside its segments", () => {
		const glyph = rule('html[data-input="touch"] [data-choice-row] > [data-setting-info]');
		expect(glyph).toMatch(/margin-inline-start:\s*12px/);
		expect(glyph).toMatch(/--hit-gap-x:\s*20px/);
		expect(glyph).toMatch(/--hit-gap-y:\s*20px/);
		expect(read("../components/layout/composer/ChoiceRow.tsx")).toContain("items-center gap-2 py-0.5");
	});

	it("keeps Stats' (i) clear of Sync beside it, a 36 px target that wraps with Sync", () => {
		expect(rule('html[data-input="touch"] [data-stats-sync]')).toMatch(/gap:\s*12px/);
		const glyph = rule('html[data-input="touch"] [data-stats-sync] > [data-setting-info]');
		expect(glyph).toMatch(/--hit-gap-x:\s*20px/);
		expect(glyph).toMatch(/--hit-gap-y:\s*20px/);
		declares("../components/stats/AllSessionsStats.tsx", 'className="flex items-center gap-2" data-stats-sync');
	});

	it("spaces a figure header's buttons 10 px apart on touch, each a 36 px target", () => {
		expect(rule('html[data-input="touch"] [data-figure-header]')).toMatch(
			/--hit-gap-x:\s*10px;[^}]*--hit-gap-y:\s*10px/,
		);
		expect(
			rule('html[data-input="touch"] [data-figure-header] :is([data-figure-actions], [data-figure-mode])'),
		).toMatch(/gap:\s*10px/);
	});

	it("gives a schedule's day buttons room for a 36 px reach up and down", () => {
		expect(rule('html[data-input="touch"] [data-schedule-days]')).toMatch(
			/row-gap:\s*14px;[^}]*--hit-gap-x:\s*10px;[^}]*--hit-gap-y:\s*14px/,
		);
	});

	it("scopes touch spacing to named controls", () => {
		expect(css).not.toMatch(/:is\(div, span, (?:li|form|h2)\)[^{}]*:has\(/);
	});
	it("lets a stacked Settings row's buttons reach 7 px up and down on a phone, under the label's info line", () => {
		expect(
			rule(
				'html[data-shell="phone"] .settings-content .settings-field-row:not(.settings-field-row-compact) > .settings-field-control',
			),
		).toMatch(/--hit-gap-y:\s*14px/);
	});

	it("declares the gap of the wrapping rows and clusters the audit found", () => {
		declares("../components/modes/AutopilotConfig.tsx", "data-autopilot-run-actions");
		declares("../components/settings/RemoteSection.tsx", "data-remote-addresses");
		declares("../components/dialogs/BenchmarkDialog.tsx", "data-benchmark-models", "data-benchmark-chips");
		// Room as well as a bound: each reach is its own box plus half the gap, so 4-6 px left them 26-29 px high.
		expect(rule('html[data-input="touch"] [data-autopilot-run-actions]')).toMatch(
			/gap:\s*10px;[^}]*--hit-gap-x:\s*10px;[^}]*--hit-gap-y:\s*10px/,
		);
		expect(rule('html[data-input="touch"] [data-remote-addresses]')).toMatch(/--hit-gap-y:\s*14px/);
		expect(rule('html[data-input="touch"] [data-remote-addresses] > li')).toMatch(/padding-block:\s*7px/);
		expect(rule('html[data-input="touch"] [data-benchmark-models] > :not(:last-child)')).toMatch(
			/margin-block-end:\s*12px/,
		);
		expect(rule('html[data-input="touch"] [data-benchmark-chips]')).toMatch(/gap:\s*12px;[^}]*--hit-gap-y:\s*12px/);
		// A finished work card's chips reach 36 (26 before), staying clear of the steps header and inside the
		// card; the phone Run sheet's Autopilot buttons sit 14 px apart (10 left a phone's 24 px buttons 32).
		expect(rule('html[data-input="touch"] .omp-work-facts')).toMatch(/gap:\s*14px;[^}]*margin-top:\s*4px/);
		expect(rule('html[data-input="touch"] .omp-work-metrics')).toMatch(
			/gap:\s*14px 10px;[^}]*--hit-gap-x:\s*10px;[^}]*--hit-gap-y:\s*10px/,
		);
		// A failed fact's verdict block and its "+N more failed" line are each a touch row tall (a box is its reach) and
		// sit flush; the copy button rides in the head and reaches 36 sideways without taking the Steps toggle's tap.
		expect(rule('html[data-input="touch"] :is(.omp-work-verdict, .omp-work-verdict-more)')).toMatch(
			/min-height:\s*var\(--sc-row-touch\)/,
		);
		expect(rule('html[data-input="touch"] .omp-work-verdict-group')).toMatch(/--hit-gap-y:\s*0px/);
		expect(rule('html[data-input="touch"] .omp-work-head-side .omp-work-copy')).toMatch(
			/--hit-gap-x:\s*12px;[^}]*margin-inline-end:\s*4px/,
		);
		expect(rule('html[data-input="touch"] .omp-work-head-side')).toMatch(/--hit-gap-y:\s*12px/);
		expect(rule('html[data-shell="phone"] [data-autopilot-run-actions]')).toMatch(
			/gap:\s*14px;[^}]*--hit-gap-x:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		// A work card's step chips are 36 px taps under any finger (portrait phones and tablets drew 26 × 28).
		expect(rule('html[data-input="touch"] .omp-live-work-chips')).toMatch(
			/gap:\s*12px;[^}]*padding-block:\s*6px;[^}]*margin-block:\s*-6px;[^}]*--hit-gap-x:\s*12px;[^}]*--hit-gap-y:\s*12px/,
		);
		// A GitHub section's toolbar wrapped at 360 px and New issue on its second line took the search field's bottom
		// edge (8 px apart, unbounded); 10 px left the button 32 px high.
		declares("../components/agents/github/shared.tsx", "data-github-toolbar");
		// The Autopilot sheet's Start took its warning (i)'s right edge on a 320 px phone (8 px apart, unbounded).
		declares("../components/modes/AutopilotConfig.tsx", "data-autopilot-start-row");
		// The debug console's example buttons wrapped 8 px apart at 320 px and Attach took Launch's bottom edge.
		declares("../components/dialogs/DebugConsoleDialog.tsx", "data-debug-examples");
		expect(rule('html[data-input="touch"] [data-debug-examples]')).toMatch(
			/gap:\s*14px;[^}]*--hit-gap-x:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		expect(rule('html[data-input="touch"] [data-autopilot-start-row]')).toMatch(
			/gap:\s*20px;[^}]*--hit-gap-x:\s*20px/,
		);
		expect(rule('html[data-input="touch"] [data-github-toolbar]')).toMatch(
			/row-gap:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		// A dialog's or sheet's footer wrapped at 320 px and Cancel took Apply's top edge on the next line (model setup);
		// Settings › Permissions' scan scope took Scan's top edge the same way (8 px apart, unbounded).
		expect(rule('html[data-input="touch"] :is(.omp-dialog-foot, .omp-sheet-foot)')).toMatch(
			/row-gap:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		declares("../components/settings/SecuritySection.tsx", "data-security-scan-row");
		expect(rule('html[data-input="touch"] [data-security-scan-row]')).toMatch(
			/row-gap:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		// The goal dock bar: an iPad held sideways handed a tap on Pause's right edge to Edit (8 px apart, unbounded).
		declares("../components/chat/dock/GoalDockBar.tsx", "data-goal-dock");
		expect(rule('html[data-input="touch"] [data-goal-dock]')).toMatch(
			/gap:\s*10px;[^}]*--hit-gap-x:\s*10px;[^}]*--hit-gap-y:\s*12px/,
		);
		// On a phone its 24 px buttons reached 32 × 34 with those gaps; 14 px each way reaches 36 inside the 38 px bar.
		expect(rule('html[data-shell="phone"][data-input="touch"] [data-goal-dock]')).toMatch(
			/gap:\s*14px;[^}]*--hit-gap-x:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		// The Autopilot board: Pause, End and Stop now reach 36 from 14 px apart; a section head's copy and a row's own
		// pin or ✕ reach the touch row, never past the board's edge (a docked board scrolled sideways by 2 px).
		declares("../components/autopilot/AutopilotBoard.tsx", "data-autopilot-controls");
		expect(rule('html[data-input="touch"] [data-autopilot-controls]')).toMatch(
			/column-gap:\s*14px;[^}]*row-gap:\s*14px;[^}]*--hit-gap-x:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		expect(rule('html[data-input="touch"] .omp-work-board-row > button')).toMatch(
			/--hit-gap-x:\s*12px;[^}]*--hit-gap-y:\s*10px/,
		);
		expect(rule('html[data-input="touch"] .omp-work-board-title > .omp-work-board-aside')).toMatch(
			/padding-inline-end:\s*8px;[^}]*--hit-gap-x:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		// The Work tree's icon button ends its section's head like the aside: 36 from a 22 px box, 8 px in from the edge.
		expect(rule('html[data-input="touch"] .omp-work-board-title > .omp-work-board-action')).toMatch(
			/margin-inline-end:\s*8px;[^}]*--hit-gap-x:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		// The Changes view: its 24 px controls behind a 1 px border reach 36 from 14 px apart; a file row's parts are
		// as tall as the row (they drew 26 px with no reach between the flush rows).
		expect(rule('html[data-input="touch"] .omp-changes [data-scm-bar]')).toMatch(/gap:\s*14px/);
		expect(rule('html[data-input="touch"] .omp-changes [data-scm-actions]')).toMatch(
			/column-gap:\s*14px;[^}]*--hit-gap-x:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		expect(
			rule('html[data-input="touch"] .omp-changes [data-staged] > :is([data-scm-stage], .omp-list-row)'),
		).toMatch(/align-self:\s*stretch/);
		// The discard icon keeps its size (a tablet keeps the desktop's controls): only its reach grows.
		const discard = rule('html[data-input="touch"] .omp-changes [data-scm-undo]');
		expect(discard).toMatch(/--hit-gap-y:\s*14px/);
		expect(discard).not.toMatch(/\b(width|height):/);
		const topbar = css.lastIndexOf('\nhtml[data-shell="phone"] .omp-panel-topbar {');
		expect(css.slice(topbar, css.indexOf("}", topbar))).toMatch(/--hit-gap-y:\s*14px/);
		// A phone's side-panel icons draw 24 px behind a 1 px border: 14 px apart, bounded at 14, they reach 36.
		declares("../components/panels/TerminalPanel.tsx", "data-terminal-head");
		declares("../components/panels/FilesPanel.tsx", "data-file-viewer-head");
		declares("../components/common/EmptyState.tsx", "data-empty-actions");
		expect(rule('html[data-input="touch"] [data-empty-actions]')).toMatch(/--hit-gap-y:\s*initial/);
		declares("../components/panels/TerminalPanel.tsx", 'touch ? "gap-2.5 [--hit-gap-x:10px]" : "gap-1"');
		declares("../components/dialogs/ImportForeignDialog.tsx", 'touch ? "gap-2.5 [--hit-gap-x:10px]" : "gap-1"');
		// Checkbox and radio rows a few px apart: each a row high, its reach ending half way to the next (a 44 px reach
		// from a 17 px label toggled the row under it).
		declares("../components/dialogs/FeedbackDialog.tsx", "data-feedback-include");
		expect(rule('html[data-input="touch"] [data-feedback-include]')).toMatch(/--hit-gap-y:\s*4px/);
		expect(rule('html[data-input="touch"] [data-feedback-include] :is(label, summary)')).toMatch(
			/padding-block:\s*10px/,
		);
		expect(rule('html[data-input="touch"] [data-feedback-include] [data-setting-info]')).toMatch(
			/--hit-gap-x:\s*20px;[^}]*--hit-gap-y:\s*20px/,
		);
		// A multi-question card's step tabs 10 px apart, outranking the segmented bar's 2 px bound; a phone's figure
		// header buttons (24 px) 14 px apart.
		declares("../components/dialogs/prompt/QuestionCard.tsx", "data-ask-steps");
		expect(rule('html[data-input="touch"] [data-ask-steps][role="tablist"][data-segmented]')).toMatch(
			/gap:\s*10px;[^}]*--hit-gap-x:\s*10px/,
		);
		expect(rule('html[data-shell="phone"][data-input="touch"] [data-figure-header]')).toMatch(
			/--hit-gap-x:\s*14px;[^}]*--hit-gap-y:\s*14px/,
		);
		expect(
			rule(
				'html[data-shell="phone"][data-input="touch"] [data-figure-header] :is([data-figure-actions], [data-figure-mode])',
			),
		).toMatch(/gap:\s*14px/);
		// A phone's message actions (24 px) 14 px apart; the sidebar update card's buttons reach 36 from 10 px apart.
		expect(rule('html[data-shell="phone"][data-input="touch"] .omp-message-actions')).toMatch(
			/gap:\s*14px;[^}]*--hit-gap-x:\s*14px/,
		);
		declares("../components/layout/sidebar/SidebarUpdateCard.tsx", "omp-update-card");
		expect(rule('html[data-input="touch"] .omp-update-card')).toMatch(
			/gap:\s*10px;[^}]*--hit-gap-x:\s*10px;[^}]*--hit-gap-y:\s*10px/,
		);
		// A phone's work-card metric chips (28 px, a 26 px padding box) reach 36 through a 10 px `--hit-gap-y`, and their
		// two lines sit an 8 px row gap apart: each reach ends 4 px past its chip's border, so the lines are 36 px apart
		// with no reach crossing (at 14 px they stood 42 px apart). 7 px under the head, clear of the Steps toggle's 6 px
		// reach down (at 1 px a chip took its edge at 412 px).
		expect(rule('html[data-shell="phone"][data-input="touch"] .omp-work-metrics')).toMatch(
			/gap:\s*8px 10px;[^}]*--hit-gap-x:\s*10px;[^}]*--hit-gap-y:\s*10px/,
		);
		expect(rule(".omp-work-metric")).toMatch(/height:\s*var\(--sc-control-sm\);[^}]*border:\s*var\(--sc-hairline\)/);
		// Every chip keeps its name on a phone: the dev server's chip was a bare globe there.
		expect(css).not.toMatch(/\.omp-work-metric[^{}]*\.omp-work-metric-label[^{}]*\{[^}]*display:\s*none/);
		expect(rule('html[data-shell="phone"][data-input="touch"] .omp-work-facts')).toMatch(/margin-top:\s*7px/);
		declares("../components/dialogs/WorktreeDialog.tsx", "data-worktree-base");
		expect(rule('html[data-input="touch"] [data-worktree-base]')).toMatch(/--hit-gap-y:\s*6px/);
		expect(rule('html[data-input="touch"] [data-worktree-base] [data-check-label]')).toMatch(
			/min-height:\s*var\(--sc-row-touch\)/,
		);
	});
});

describe("the phone composer", () => {
	it("draws +, the mic, the context ring and Send/Stop 44 px in a 44 px row", () => {
		expect(rule('html[data-shell="phone"] :is(.omp-composer-add, .omp-composer-mic, .omp-composer-action)')).toMatch(
			/width:\s*44px;\s*height:\s*44px/,
		);
		// The context ring and the Run chip's glyph are 44 px squares at least, not only 44 tall (#114). The Workflow
		// button is gone: its Orchestration section lives in the Run chip's popover (#253).
		expect(
			rule(
				'html[data-shell="phone"] .omp-composer-toolbar :is(.omp-context-usage-trigger, [data-run-settings-trigger])',
			),
		).toMatch(/min-width:\s*44px;\s*height:\s*44px/);
		expect(read("../components/layout/composer/ComposerToolbar.tsx")).not.toContain("data-orchestration-trigger");
		expect(read("../components/layout/composer/RunChip.tsx")).toContain("ComposerOrchestrationSection");
		// The Run chip's glyph draws at the 16 px of the glyphs beside it, not its desktop 14 px (#114).
		expect(rule('html[data-shell="phone"] .omp-composer-toolbar [data-run-settings-trigger] > svg')).toMatch(
			/width:\s*var\(--sc-icon-md\);\s*height:\s*var\(--sc-icon-md\)/,
		);
		expect(rule('html[data-shell="phone"] .omp-composer-toolbar')).toMatch(/min-height:\s*44px/);
		expect(read("../components/layout/composer/ComposerToolbar.tsx")).toContain('className="omp-composer-add"');
		const gap = rule(
			"html[data-shell] :is(.omp-composer-toolbar, .omp-composer-send-cluster, .omp-composer-scroll, .omp-composer-actions)",
		);
		const toolbarIcon = rule(
			'html[data-input="touch"] .omp-composer-toolbar :is([data-icon-button], .omp-context-usage-trigger)',
		);
		expect(toolbarIcon).toContain("min-inline-size: 40px");
		expect(toolbarIcon).toContain("min-block-size: 40px");
		expect(gap).toMatch(/--hit-gap-x:\s*4px/);
		expect(gap).toMatch(/--hit-gap-y:\s*18px/);
	});

	it("makes the touch gutter symmetric and the pickers' option rows 44 px", () => {
		expect(touchRoot).toMatch(/--sc-scrollbar-size:\s*0px/);
		expect(rule('html[data-input="touch"] .omp-composer-anchor [role="option"]')).toMatch(
			/min-height:\s*var\(--sc-row-action\)/,
		);
	});

	it("gives the sheets' own rows their touch height", () => {
		// The Run sheet's segmented rows (thinking, approval, delegation) and tiles are one dense line each.
		expect(rule('html[data-input="touch"] [data-choice-row] [role="radio"]')).toMatch(
			/min-height:\s*var\(--sc-row-touch\)/,
		);
		expect(rule('html[data-input="touch"] [data-switch-tile]')).toMatch(/min-height:\s*var\(--sc-row-touch\)/);
		expect(read("../components/layout/composer/ContextUsageDetails.tsx")).toContain("min-h-(--sc-row-action)");
	});
});

describe("chip rows and closable tabs on touch", () => {
	it("spaces a composer chip's actions 20 px apart, each reaching 36, and the chips 12 px apart", () => {
		const actions = rule(
			'html[data-input="touch"] :is([data-outbox-item], [data-restored-item], .omp-attach-row > [data-strip-item])',
		);
		expect(actions).toMatch(/column-gap:\s*20px;[^}]*--hit-gap-x:\s*20px;[^}]*--hit-gap-y:\s*20px/);
		expect(rule('html[data-input="touch"] :is([data-composer-outbox], .omp-restored-queue) > ul')).toMatch(
			/column-gap:\s*12px/,
		);
		expect(rule('html[data-input="touch"] .omp-attach-row')).toMatch(/column-gap:\s*12px;[^}]*--hit-gap-x:\s*12px/);
		expect(read("../components/layout/composer/ComposerOutbox.tsx")).toContain("data-outbox-item");
		expect(read("../components/layout/composer/ComposerRestoredQueue.tsx")).toContain("data-restored-item");
		expect(read("../components/layout/composer/ComposerAttachments.tsx")).toContain('data-strip-item=""');
	});

	it("gives a closable tab's box the touch row's height, since the tab fills it", () => {
		expect(rule('html[data-input="touch"] [role="tablist"] > [role="presentation"]')).toMatch(
			/min-height:\s*var\(--sc-row-touch\)/,
		);
		expect(read("../components/common/Tabs.tsx")).toContain('role="presentation"');
	});
});

describe("the side panel's title row on touch", () => {
	it("stays over the view under it (Files' toolbar took close's bottom at 834)", () => {
		expect(rule('html[data-input="touch"] .omp-panel-topbar')).toMatch(
			/position:\s*relative;[^}]*z-index:\s*var\(--sc-z-raised\)/,
		);
	});
});

it("bounds the A2UI chip reach on both axes and gives check and radio labels a full touch row", () => {
	const chips = rule('html[data-input="touch"] [data-a2ui-choices="chips"]');
	expect(chips).toContain("gap: var(--hit-gap-y) var(--hit-gap-x)");
	for (const axis of ["x", "y"]) expect(chips).toContain(`--hit-gap-${axis}: var(--sc-space-3)`);
	const rows = rule('html[data-input="touch"] [data-a2ui-surface] [data-check-label]');
	expect(rows).toContain("min-height: var(--sc-row-touch)");
	expect(rows).toContain("--hit-gap-y: var(--sc-space-1-5)");
});
