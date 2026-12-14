import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

const SCRIPTS = fileURLToPath(new URL(".", import.meta.url));
const MODULES = fileURLToPath(new URL("../node_modules", import.meta.url));

describe("lint-surfaces --only", () => {
	let repo = "";
	const run = (...args) =>
		spawnSync("node", ["scripts/lint-surfaces.mjs", ...args], { cwd: repo, encoding: "utf8", timeout: 120_000 });
	const write = (file, text) => {
		mkdirSync(path.dirname(path.join(repo, file)), { recursive: true });
		writeFileSync(path.join(repo, file), text);
	};

	// A repository holding the lints and two renderer files, so a violation outside `--only` cannot be seen by chance.
	beforeEach(() => {
		repo = mkdtempSync(path.join(tmpdir(), "lint-surfaces-"));
		mkdirSync(path.join(repo, "scripts"));
		for (const file of readdirSync(SCRIPTS))
			if (/^lint-[^/]+\.mjs$/.test(file) && !file.endsWith(".test.mjs"))
				copyFileSync(path.join(SCRIPTS, file), path.join(repo, "scripts", file));
		write("scripts/lint-duplicate-rules-allow.json", "[]\n");
		write("scripts/lint-surface-fills.json", "{}");
		symlinkSync(MODULES, path.join(repo, "node_modules"), "junction");
		for (const dir of ["e2e", "src/preload", "src/shared", "resources/gui-bridge"])
			mkdirSync(path.join(repo, dir), { recursive: true });
		write("src/renderer/Bad.tsx", 'export const a = <p className="text-[12px]">x</p>;\n');
		write("src/renderer/Good.tsx", 'export const a = <p className="text-sc-body">x</p>;\n');
	});
	afterEach(() => rmSync(repo, { recursive: true, force: true }));

	it("finds a violation in the whole tree without it, and only in a named file with it", () => {
		const all = run();
		expect(all.status).toBe(1);
		expect(all.stderr).toContain("Bad.tsx:1  raw pixel font class");
		const bad = run("--only", "src/renderer/Bad.tsx");
		expect(bad.status).toBe(1);
		expect(bad.stderr).toContain("Bad.tsx:1  raw pixel font class");
		const good = run("--only", "src/renderer/Good.tsx", "src/renderer/gone-since.tsx");
		expect(good.status).toBe(0);
		expect(good.stdout).toContain("surface policy: clean");
	});

	it("checks every renderer rule on the same source, preserving line numbers", () => {
		const file = "src/renderer/Checks.tsx";
		write(
			file,
			[
				'if (e.key === "Enter") go();',
				"void window.omp.run();",
				"x.toLocaleString();",
				"const icon = <Icon size={10} />;",
			].join("\n"),
		);
		const result = run("--only", file);
		expect(result.status).toBe(1);
		for (const text of ["1  Enter without IME", "2  rejection not handled", "3  OS locale", "4  use an icon scale"])
			expect(result.stderr).toContain(`Checks.tsx:${text}`);
	});

	it("rejects destination subtitles and numeric icons in secondary panels", () => {
		const file = "src/renderer/components/panels/Example.tsx";
		write(
			file,
			'import { Plus } from "lucide-react"; export const a = <PageLayout description="intro"><Plus size={11} /></PageLayout>;',
		);
		const result = run("--only", file);
		expect(result.status).toBe(1);
		expect(result.stderr).toContain("page headers have no description slot");
		expect(result.stderr).toContain("use an icon scale token");
	});
	it("rejects legacy tokens and inline mobile overrides anywhere in the renderer", () => {
		const file = "src/renderer/web/Example.tsx";
		write(
			file,
			'export const page = <div className="rounded-sm [html[data-shell=phone]_&]:hidden text-(--omp-accent)" />;',
		);
		const result = run("--only", file);
		expect(result.status).toBe(1);
		for (const reason of ["radius token", "retired legacy CSS token", "scoped responsive style"])
			expect(result.stderr).toContain(reason);
	});
	it("requires owned responsive selectors and current tokens in browser fixtures", () => {
		const css = "src/renderer/styles/example.css",
			test = "e2e/example.e2e.ts",
			view = "src/renderer/Fill.tsx";
		write(
			css,
			'html[data-shell="phone"] div:first-child, html[data-input="touch"] .truncate { color: red } html[data-input="touch"] { & .aspect-video { color: red } }',
		);
		write(test, 'const p = card.style.getPropertyValue("--omp-prompt-room");');
		write(view, 'const cls = "bg-(--sc-surface-canvas) bg-[var(--sc-surface-elevated)]";');
		const bad = run("--only", css, test, view);
		expect(bad.status).toBe(1);
		for (const reason of [
			"div:first-child",
			".truncate",
			".aspect-video",
			"e2e/example.e2e.ts:1  retired",
			"static content fill  bg-(",
			"static content fill  bg-[",
		])
			expect(bad.stderr).toContain(reason);
		write(css, 'html[data-shell="phone"] [data-card-head] { color: red }');
		write(test, 'const p = page.locator(".omp-card").getPropertyValue("--sc-prompt-room");');
		write(view, 'const cls = "hover:bg-(--sc-surface-canvas)";');
		expect(run("--only", css, test, view).status).toBe(0);
	});
	it("runs the duplicate rules on the whole tree whichever files it names", () => {
		const rule = "export const SAME = /^same-rule-[a-z]+$/;\n";
		write("src/preload/a.ts", rule);
		write("src/shared/b.ts", rule);
		const result = run("--only", "src/renderer/Good.tsx");
		expect(result.status).toBe(1);
		expect(result.stderr).toContain("duplicate rule");
		expect(run("--only").status).toBe(1);
	});
});
