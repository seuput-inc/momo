/**
 * The vendored skill packs and how each one is kept current. One table, one rule:
 *
 *   bun scripts/skill-packs.ts check [<name>] [--github-output]  pin vs newest eligible upstream (no files written)
 *   bun scripts/skill-packs.ts bump <name>    move <name>'s pin to its newest eligible upstream, resync, regenerate
 *                                             the notices and verify; exits 0 with nothing written when it is current,
 *                                             and a failed step puts every file it wrote back (skill-pack-rollback.ts)
 *   bun scripts/skill-packs.ts version <name> the pinned version
 *
 * Eligible = the newest descendant of the pin touching the pack's upstream paths, taken as soon as it is public.
 * `.github/workflows/skills-bump.yml` runs this daily and commits each bump that passes to main.
 */
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { z } from "zod";
import { withRollback } from "./skill-pack-rollback";

const ROOT = path.resolve(import.meta.dir, "..");
const WINDOWS = process.platform === "win32";

interface Pack {
	name: string;
	/** The pin file, relative to the repository; only its `commit`/`version` lines are rewritten. */
	config: string;
	/** package.json script that regenerates the vendored copy from the pin. */
	sync: string;
	tests: string[];
	repo: string;
	/** Commits touching these upstream inputs (including release metadata) count. */
	paths: string[];
	/** Upstream JSON file whose `version` names the release at a commit. */
	versionFile: string;
	/** What its sync writes besides its folder and `THIRD_PARTY_NOTICES.txt` (its license copy, a generated module). */
	writes: string[];
}

const PACKAGING_TESTS = ["scripts/verify-no-node.test.ts", "src/renderer/lib/command-registry-coverage.test.ts"];
/**
 * The built-in formal-verification skill (resources/momo-builtin/formal) is no pack's, so no bump rewrites it; these
 * keep any pack's bump from undoing it: a rival skill, a link to the pstack skills it replaced, its routing dropped,
 * or stock no longer listing it next to the bumped pack (the stock test needs omp, which the bump job installs).
 */
const FORMAL_TESTS = ["scripts/tooling/formal/pack-guard.test.ts", "scripts/tooling/formal/formal-stock.test.ts"];

const BuiltinPackManifest = z.object({
	version: z.literal(1),
	source: z.object({
		repo: z.string().min(1),
		branch: z.string().min(1),
	}),
	packs: z
		.array(
			z.object({
				id: z.string().min(1),
				name: z.string().min(1),
				config: z.string().min(1),
				manifest: z.string().min(1),
				repo: z.string().min(1),
				paths: z.array(z.string().min(1)).min(1),
				versionFile: z.string().min(1),
				sync: z.string().min(1),
				writes: z.array(z.string().min(1)),
				/** Manifest entries the runtime updater fetches from another repository path (`LICENSE` → `LICENSES/…`). */
				repoFiles: z.record(z.string().min(1), z.string().min(1)).optional(),
				tests: z.array(z.string().min(1)),
			}),
		)
		.min(1),
});

const BUILTIN_ROOT = path.join(ROOT, "resources/momo-builtin");

const PACKS: Pack[] = BuiltinPackManifest.parse(
	JSON.parse(fs.readFileSync(path.join(BUILTIN_ROOT, "builtin-packs.json"), "utf8")),
).packs.map(entry => ({
	name: entry.id,
	writes: entry.writes,
	config: path.posix.join("resources/momo-builtin", entry.config),
	repo: entry.repo,
	paths: entry.paths,
	versionFile: entry.versionFile,
	sync: entry.sync,
	tests: [...entry.tests, ...PACKAGING_TESTS, ...FORMAL_TESTS],
}));

const Pin = z.object({
	commit: z.string().min(1),
	version: z.string(),
});
const Versioned = z.object({ version: z.string() });

interface Release {
	ref: string;
	version: string;
	at: Date;
}

interface Status {
	pack: Pack;
	pinned: Release;
	/** Newest upstream release, when newer than the pin. */
	eligible: Release | null;
}

function readPin(pack: Pack): z.infer<typeof Pin> {
	return Pin.parse(JSON.parse(fs.readFileSync(path.join(ROOT, pack.config), "utf8")));
}

/** Rewrite only the pin's top-level `commit`/`version` lines, so the rest of the hand-formatted file stays. */
function writePin(pack: Pack, release: Release): void {
	const file = path.join(ROOT, pack.config);
	let text = fs.readFileSync(file, "utf8");
	for (const [key, value] of [
		["commit", release.ref],
		["version", release.version],
	]) {
		const pattern = new RegExp(`^(\\t"${key}": )"[^"]*"`, "m");
		if (!pattern.test(text)) throw new Error(`${pack.config} has no top-level "${key}"`);
		text = text.replace(pattern, `$1"${value}"`);
	}
	fs.writeFileSync(file, text);
}

function packStatus(pack: Pack): Status {
	const pin = readPin(pack);
	const pinned = pin.commit;
	const dir = fs.mkdtempSync(path.join(os.tmpdir(), `${pack.name}-pin-`));
	const git = (...args: string[]) => execFileSync("git", ["-C", dir, ...args], { encoding: "utf8" }).trim();
	const release = (ref: string): Release => ({
		ref,
		version: Versioned.parse(JSON.parse(git("show", `${ref}:${pack.versionFile}`))).version,
		at: new Date(git("show", "-s", "--format=%cI", ref)),
	});
	/** Only a descendant of the pin is newer: a pin past the folder's last change stays. */
	const newerThanPin = (ref: string) => {
		if (!ref || ref === pinned) return false;
		try {
			execFileSync("git", ["-C", dir, "merge-base", "--is-ancestor", pinned, ref], { stdio: "ignore" });
			return true;
		} catch {
			return false;
		}
	};
	try {
		execFileSync("git", ["clone", "-q", "--filter=blob:none", "--bare", `https://github.com/${pack.repo}`, dir]);
		const eligibleRef = git("log", "-1", "--format=%H", "HEAD", "--", ...pack.paths);
		return {
			pack,
			pinned: { ref: pinned, version: pin.version, at: new Date(git("show", "-s", "--format=%cI", pinned)) },
			eligible: newerThanPin(eligibleRef) ? release(eligibleRef) : null,
		};
	} finally {
		fs.rmSync(dir, { recursive: true, force: true });
	}
}

function statusLine({ pack, pinned, eligible }: Status): string {
	const label = (release: Release) => {
		const at = release.at.toISOString().slice(0, 16);
		return `${release.version} (${release.ref.slice(0, 7)}, ${at}Z)`;
	};
	const lines = [`${pack.name}: pinned ${label(pinned)}`];
	lines.push(eligible ? `  newer: ${label(eligible)}` : "  current: nothing newer");
	return lines.join("\n");
}

function packNamed(name: string): Pack {
	const pack = PACKS.find(entry => entry.name === name);
	if (!pack) throw new Error(`unknown pack "${name}" (known: ${PACKS.map(entry => entry.name).join(", ")})`);
	return pack;
}

function run(command: string, args: string[]): void {
	console.log(`$ ${command} ${args.join(" ")}`);
	execFileSync(command, args, { cwd: ROOT, stdio: "inherit", shell: WINDOWS });
}

function bump(pack: Pack): void {
	if (!Bun.which("omp")) throw new Error(`${pack.name}'s stock tests need an installed omp`);
	const status = packStatus(pack);
	console.log(statusLine(status));
	const eligible = status.eligible;
	if (!eligible) return;
	withRollback(ROOT, [path.dirname(pack.config), "THIRD_PARTY_NOTICES.txt", ...pack.writes], () => {
		writePin(pack, eligible);
		run("bun", ["run", pack.sync]);
		run("bun", ["run", "gen:licenses"]);
		run("bunx", ["vitest", "run", ...pack.tests]);
		run("bun", ["run", "licenses:check"]);
	});
	console.log(`bumped ${pack.name} to ${eligible.version}`);
}

const [command, name] = process.argv.slice(2);
if (command === "check") {
	const statuses = (name && !name.startsWith("--") ? [packNamed(name)] : PACKS).map(packStatus);
	for (const status of statuses) console.log(statusLine(status));
	const outdated = statuses.filter(status => status.eligible).map(status => status.pack.name);
	console.log(outdated.length ? `outdated: ${outdated.join(" ")}` : "every pack is current");
	if (process.argv.includes("--github-output") && process.env.GITHUB_OUTPUT)
		fs.appendFileSync(process.env.GITHUB_OUTPUT, `outdated=${outdated.join(" ")}\n`);
} else if (command === "bump" && name) {
	bump(packNamed(name));
} else if (command === "version" && name) {
	console.log(readPin(packNamed(name)).version);
} else {
	throw new Error("usage: bun scripts/skill-packs.ts check [<name>] [--github-output] | bump <name> | version <name>");
}
