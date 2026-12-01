import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { withRollback } from "./skill-pack-rollback";

const roots: string[] = [];
afterEach(() => {
	for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true });
});

/** A repository with a pack folder (a skill, a nested reference, a link), its license copy and the notices. */
function repo(): string {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "skill-pack-repo-"));
	roots.push(root);
	const pack = path.join(root, "resources/omp-builtin/demo");
	fs.mkdirSync(path.join(pack, "skills/one/references"), { recursive: true });
	fs.writeFileSync(path.join(pack, "demo-config.json"), '{\n\t"commit": "old",\n\t"version": "1.0.0"\n}\n');
	fs.writeFileSync(path.join(pack, "skills/one/SKILL.md"), "# one v1\n");
	fs.writeFileSync(path.join(pack, "skills/one/references/a.md"), "a v1\n");
	fs.symlinkSync("SKILL.md", path.join(pack, "skills/one/LINK.md"));
	fs.mkdirSync(path.join(root, "LICENSES"));
	fs.writeFileSync(path.join(root, "LICENSES/MIT-demo.txt"), "license v1\n");
	fs.writeFileSync(path.join(root, "THIRD_PARTY_NOTICES.txt"), "notices v1\n");
	return root;
}

/** Every file under `dir` with its bytes (a link as its target), so two trees compare exactly. */
function snapshot(dir: string): Record<string, string> {
	const out: Record<string, string> = {};
	const walk = (at: string) => {
		for (const entry of fs.readdirSync(at, { withFileTypes: true })) {
			const full = path.join(at, entry.name);
			const rel = path.relative(dir, full);
			if (entry.isSymbolicLink()) out[rel] = `-> ${fs.readlinkSync(full)}`;
			else if (entry.isDirectory()) walk(full);
			else out[rel] = fs.readFileSync(full, "utf8");
		}
	};
	walk(dir);
	return out;
}

const PATHS = ["resources/omp-builtin/demo", "THIRD_PARTY_NOTICES.txt", "LICENSES/MIT-demo.txt", "src/generated.ts"];

describe("a built-in skill pack bump", () => {
	it("puts every file back when a step fails half way, added and removed files included", () => {
		const root = repo();
		const before = snapshot(root);
		const pack = path.join(root, "resources/omp-builtin/demo");
		expect(() =>
			withRollback(root, PATHS, () => {
				fs.writeFileSync(path.join(pack, "demo-config.json"), '{"commit":"new","version":"2.0.0"}');
				fs.rmSync(path.join(pack, "skills/one"), { recursive: true });
				fs.mkdirSync(path.join(pack, "skills/two"), { recursive: true });
				fs.writeFileSync(path.join(pack, "skills/two/SKILL.md"), "# two\n");
				fs.writeFileSync(path.join(root, "THIRD_PARTY_NOTICES.txt"), "notices v2\n");
				fs.mkdirSync(path.join(root, "src"));
				fs.writeFileSync(path.join(root, "src/generated.ts"), "export {};\n");
				throw new Error("pack tests failed");
			}),
		).toThrow(/pack tests failed[\s\S]*rolled back/);
		// The `src` folder the step made stays (no tracked file in it); only the listed paths are the bump's.
		fs.rmSync(path.join(root, "src"), { recursive: true, force: true });
		expect(snapshot(root)).toEqual(before);
	});

	it("keeps what a passing bump wrote and leaves no copy behind", () => {
		const root = repo();
		const leftovers = () => fs.readdirSync(os.tmpdir()).filter(name => name.startsWith("skill-pack-rollback-"));
		const others = new Set(leftovers());
		const result = withRollback(root, PATHS, () => {
			fs.writeFileSync(path.join(root, "resources/omp-builtin/demo/skills/one/SKILL.md"), "# one v2\n");
			return "bumped";
		});
		expect(result).toBe("bumped");
		expect(fs.readFileSync(path.join(root, "resources/omp-builtin/demo/skills/one/SKILL.md"), "utf8")).toBe(
			"# one v2\n",
		);
		expect(leftovers().filter(name => !others.has(name))).toEqual([]);
	});

	it("refuses a path outside the repository before touching anything, the user's own skill folders included", () => {
		const root = repo();
		const before = snapshot(root);
		let ran = false;
		for (const outside of ["..", "../elsewhere", path.join(os.homedir(), ".claude", "skills"), ""]) {
			expect(() =>
				withRollback(root, [outside], () => {
					ran = true;
				}),
			).toThrow(/is not inside/);
		}
		expect(ran).toBe(false);
		expect(snapshot(root)).toEqual(before);
	});
});
