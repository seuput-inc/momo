/**
 * The formal-verification skill on the installed omp (skipped without one): a real session built in a private HOME
 * and agent dir through `stock-probe.ts`. Pins what the design promises:
 * - `-e resources/momo-builtin/formal` makes stock list `momo-formal-verify` (model-invocable, not hidden) and
 *   `skill://` reads its SKILL.md and a reference file;
 * - a user's own skill named `formal-verify` (proof-skills, agent-formal-verify) coexists with it: neither is
 *   renamed, shadowed or dropped, which is why ours is not called `formal-verify`;
 * - the skill adds a small, bounded number of prompt tokens.
 */
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { ompPackageRoot, systemOmp } from "../omp-runtime";
import { stockFixtureEnv, stopOmpDaemon } from "../test-bridge-probe";
import { removeWhenFree } from "../test-folders";

interface Probe {
	usedTokens: number;
	skillsTokens: number;
	skills: { name: string; path: string; hidden: boolean }[];
	read: Record<string, string>;
}

const FORMAL = path.join(__dirname, "../../../resources/momo-builtin/formal");
const stock = await systemOmp();
const packageRoot = stock.ok ? ompPackageRoot(stock.runtime.bin) : null;
const home = mkdtempSync(path.join(tmpdir(), "omp-formal-stock-"));
const env = stockFixtureEnv(home);

function probe(roots: string[], userSkills: Record<string, string> = {}): Probe {
	const agentDir = path.join(home, "agent");
	const cwd = path.join(home, "project");
	mkdirSync(agentDir, { recursive: true });
	mkdirSync(cwd, { recursive: true });
	for (const [name, text] of Object.entries(userSkills)) {
		mkdirSync(path.join(agentDir, "skills", name), { recursive: true });
		writeFileSync(path.join(agentDir, "skills", name, "SKILL.md"), text);
	}
	const out = execFileSync("bun", [path.join(__dirname, "stock-probe.ts"), packageRoot ?? "", cwd, ...roots], {
		cwd,
		encoding: "utf8",
		env,
		timeout: 90_000,
	});
	return JSON.parse(out.trim().split("\n").at(-1) ?? "{}") as Probe;
}

afterAll(async () => {
	if (packageRoot) stopOmpDaemon(home, env);
	await removeWhenFree(home);
});

describe.skipIf(!packageRoot)("the formal-verification skill on the installed omp", () => {
	const without = packageRoot ? probe([]) : undefined;
	const withFormal = packageRoot ? probe([FORMAL]) : undefined;

	it("lists the skill, model-invocable, from the -e root, and reads it through skill://", () => {
		const ours = withFormal?.skills.filter(skill => skill.path.startsWith(FORMAL)) ?? [];
		expect(ours.map(skill => skill.name)).toEqual(["momo-formal-verify"]);
		expect(ours[0]?.hidden).toBe(false);
		expect(withFormal?.read["skill://momo-formal-verify"]).toContain("name: momo-formal-verify");
		expect(withFormal?.read["skill://momo-formal-verify/references/workflows.md"]).not.toMatch(/^error/);
		expect(without?.skills.some(skill => skill.name === "momo-formal-verify")).toBe(false);
	});

	it("adds a bounded number of prompt tokens", () => {
		const added = (withFormal?.usedTokens ?? 0) - (without?.usedTokens ?? 0);
		expect(added).toBeGreaterThan(0);
		expect(added).toBeLessThan(200);
	});

	it("coexists with a user's own formal-verify skill instead of being shadowed or renamed", () => {
		const theirs =
			"---\nname: formal-verify\ndescription: The user's own formal verification skill.\n---\n\nTheirs.\n";
		const both = probe([FORMAL], { "formal-verify": theirs });
		const names = both.skills.map(skill => skill.name);
		expect(names).toContain("formal-verify");
		expect(names).toContain("momo-formal-verify");
		expect(names.filter(name => name.includes("formal-verify"))).toHaveLength(2);
		expect(both.skills.find(skill => skill.name === "momo-formal-verify")?.path.startsWith(FORMAL)).toBe(true);
	}, 120_000);

	it("stays the one momo-formal-verify beside every pack a bump rewrites, mounted as a spawn mounts them", () => {
		// The roots `sidecar-factory.ts` mounts with every switch on, in its order.
		const builtin = path.dirname(FORMAL);
		const packs = ["skills", "pstack", "ecc", "formal", "interfaces", "matt", "ponytail"].map(name =>
			name === "skills" ? builtin : path.join(builtin, name),
		);
		const all = probe(packs);
		const ours = all.skills.filter(skill => skill.name.includes("momo-formal-verify"));
		expect(ours.map(skill => skill.name)).toEqual(["momo-formal-verify"]);
		expect(ours[0]?.path.startsWith(FORMAL)).toBe(true);
		expect(ours[0]?.hidden).toBe(false);
		// No pack brings back a skill for the same job under its own name (the user skill an earlier case left in this
		// HOME is the user's, not a pack's).
		const rivals = all.skills.filter(
			skill =>
				packs.some(root => skill.path.startsWith(`${root}${path.sep}`)) &&
				!skill.path.startsWith(FORMAL) &&
				skill.name
					.toLowerCase()
					.split(/[-_/\s]+/)
					.some(word => ["formal", "statechart", "tla", "tlaplus", "tlc", "lean", "kani"].includes(word)),
		);
		expect(rivals.map(skill => `${skill.name} (${skill.path})`)).toEqual([]);
		expect(all.read["skill://momo-formal-verify"]).toContain("name: momo-formal-verify");
	}, 120_000);
});
