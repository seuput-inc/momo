/**
 * This repository's rules: a small AGENTS.md in front of every request, and each area's detail in `.momo/rules/` that
 * omp lists as domain rules and serves as `rule://<name>` (read on demand).
 *
 * Why: AGENTS.md grew to 792 KB, and omp put all of it in front of every request of every session here (a one-word
 * reply on `smol` wrote 323,006 prompt tokens to the cache, $0.32). Split, the same request is about a tenth of that.
 * The size bound keeps it from growing back; the stock half checks that the installed omp still finds every rule.
 */
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { parseArgs } from "../watch-run";
import { ompPackageRoot, systemOmp } from "./omp-runtime";

const REPO = path.join(__dirname, "../..");
const RULES = path.join(REPO, ".momo/rules");
const AGENTS_MD_MAX_BYTES = 32 * 1024;
const agents = readFileSync(path.join(REPO, "AGENTS.md"), "utf8");
const ruleNames = readdirSync(RULES)
	.filter(file => file.endsWith(".md"))
	.map(file => file.slice(0, -3))
	.sort();

describe("AGENTS.md and the area rules", () => {
	it("fits the full project instructions in the first 32 KiB", () => {
		expect(Buffer.byteLength(agents)).toBeLessThan(AGENTS_MD_MAX_BYTES);
	});

	it("keeps safety, user data, Git, integration and verification rules in the initial instructions", () => {
		const initial = Buffer.from(agents).subarray(0, AGENTS_MD_MAX_BYTES).toString();
		for (const rule of [
			"Before changing a file an area covers",
			"Never commit a secret",
			"Keep paired permissions explicit",
			"A deleted session never comes back",
			"Use the shared atomic writer",
			"A full disk never throws",
			"vitest-real-home-guard",
			"Every push runs the pre-push gate",
			"Heavy checks run on GitHub",
			"withoutGitSelectors",
			"Only the integration owner pushes",
			"never bypass a required interactive safety control",
			"Only the release owner promotes",
			"merge back into `dev`",
			"Never replace the certificate",
			"never `dangerouslySetInnerHTML`",
			"A new caller that opens a model-supplied path goes through it",
		]) {
			expect(initial).toContain(rule);
		}
	});

	it("keeps area-specific requirements discoverable by file", () => {
		for (const [name, glob, text] of [
			["stock-integration", "resources/gui-bridge/**", "One omp layer"],
			["brand-packaging", "resources/brand/**", "bun run gen:icons"],
			["build-checks", "scripts/lint-*", "lint-unhandled"],
			["renderer-conventions", "src/renderer/**", "controls-ok"],
		]) {
			const rule = readFileSync(path.join(RULES, `${name}.md`), "utf8");
			expect(rule).toContain(`  - "${glob}"`);
			expect(rule).toContain(text);
		}
	});

	it("lists every area rule in AGENTS.md, and no rule that does not exist", () => {
		const listed = [...agents.matchAll(/^- `([a-z0-9-]+)` \(`\.momo\/rules\/\1\.md`\)/gm)]
			.map(match => match[1])
			.sort();
		expect(listed).toEqual(ruleNames);
	});

	it("gives every rule a description and file globs, so omp lists it as a domain rule", () => {
		for (const name of ruleNames) {
			const text = readFileSync(path.join(RULES, `${name}.md`), "utf8");
			const front = text.match(/^---\n([\s\S]*?)\n---\n/)?.[1] ?? "";
			expect(front, name).toMatch(/^description: ".+"$/m);
			expect(front, name).toMatch(/^globs:\n {2}- "/m);
			expect(text.slice(front.length), name).toMatch(/^## /m);
		}
	});

	it("keeps rule globs unique and free of the retired src/main tree", () => {
		for (const name of ruleNames) {
			const front = readFileSync(path.join(RULES, `${name}.md`), "utf8").split("---", 2)[1] ?? "";
			const globs = [...front.matchAll(/^ {2}- "(.+)"$/gm)].map(match => match[1]);
			expect(new Set(globs).size, name).toBe(globs.length);
			expect(globs, name).not.toContainEqual(expect.stringMatching(/^src\/main\//));
		}
	});

	it("documents the native menu check and updater without their removed clients", () => {
		const native = readFileSync(path.join(RULES, "native-rust.md"), "utf8");
		expect(native).not.toContain("scripts/mac-menu-quit.ts");
		expect(native).not.toContain("src/main/update-release.ts");
		expect(native).toContain("scripts/mac-launch-check.sh");
		expect(native).toContain("crates/core/src/app_update/desktop.rs");
	});

	// Release › Steps once gave `--release --sha` as an aside to `<run-id>`; read as one call, the script refused it
	// (run 49679378404). Every watch command the rules give is a whole call the script takes.
	it("gives scripts/watch-run.ts only whole command lines it accepts", () => {
		const docs = [agents, ...ruleNames.map(name => readFileSync(path.join(RULES, `${name}.md`), "utf8"))];
		const commands = docs.flatMap(text =>
			[...text.matchAll(/`bun scripts\/watch-run\.ts ([^`]*)`/g)].map(match => match[1]),
		);
		expect(agents).toContain("`bun scripts/watch-run.ts --release --sha <pushed commit>`");
		expect(agents).toContain("`bun scripts/watch-run.ts <run-id>`");
		for (const command of commands) {
			const argv = command
				.replace(/[[\]]/g, "")
				.replace(/<(run-)?id>/g, "49679378404")
				.replace(/<[^>]+>/g, "d70482d")
				.split(/\s+/)
				.filter(Boolean);
			expect(parseArgs(argv), command).not.toBeTypeOf("string");
		}
	});
});

const stock = await systemOmp();
const packageRoot = stock.ok ? ompPackageRoot(stock.runtime.bin) : null;
const home = mkdtempSync(path.join(tmpdir(), "omp-agents-md-"));
afterAll(() => rmSync(home, { recursive: true, force: true }));

describe.skipIf(!packageRoot)("the area rules on the installed omp", () => {
	const probe = packageRoot
		? (JSON.parse(
				execFileSync("bun", [path.join(__dirname, "agents-md-probe.ts"), packageRoot, REPO, "composer"], {
					encoding: "utf8",
					env: { ...process.env, HOME: home, USERPROFILE: home, PI_CODING_AGENT_DIR: path.join(home, "agent") },
					timeout: 60_000,
				})
					.trim()
					.split("\n")
					.findLast(line => line.startsWith("{")) ?? "{}",
			) as { listed: string[]; contextFiles: string[]; read: string; usedTokens: number })
		: undefined;

	it("lists every rule as a domain rule and loads only the small AGENTS.md", () => {
		expect([...(probe?.listed ?? [])].sort()).toEqual(ruleNames);
		expect(probe?.contextFiles.map(file => path.basename(file))).toEqual(["AGENTS.md"]);
		expect(probe?.usedTokens).toBeLessThan(40_000);
	});

	it("reads a rule whole through rule://", () => {
		expect(probe?.read).toMatch(/^## Composer\n/);
	});
});
