/**
 * Copies Jakub Krehel's interface skills (https://github.com/jakubkrehel/skills, MIT) at the pin in
 * `resources/momo-builtin/interfaces/interfaces-config.json` into `resources/momo-builtin/interfaces/skills/`.
 * Preserve Momo's three references and insert their pointers only in the owning sections, below the frontmatter.
 * Skip upstream's `agents/openai.yaml` (Codex metadata). Reject other non-Markdown files, executables,
 * symlinks and unreviewed skills. Run `bun run sync:interfaces` with `INTERFACES_SRC=<clone>` for a local
 * clone. Append `-- --check` to compare the pin with the newest upstream.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import config from "../resources/momo-builtin/interfaces/interfaces-config.json" with { type: "json" };
import { withoutGitSelectors } from "../src/shared/git-env";
import { assertMitLicense } from "./sync-ponytail";

const ROOT = resolve(import.meta.dirname, "..");
const GUIDES = "skills/better-interface/references";
const VIEW = "momo_skill action=view scope=builtin name=better-interface";

// Each pointer must land exactly once, even after a daily bump. A changed heading needs review.
const POINTERS = [
	[
		"better-interface",
		"## 3. Recon before judgment",
		"Check `PRODUCT.md` and `DESIGN.md`. Use [product context](references/product-context.md) to resolve the screen's mode, [Anti-Slop](references/anti-slop.md) to test a generic pattern or [steering](references/steering.md) for a requested refinement.",
	],
	[
		"build-design",
		"## 2. Map the design onto the project",
		"Check the applicable `PRODUCT.md` and `DESIGN.md`. For the screen's mode or context setup, read [product context](skill://better-interface/references/product-context.md). The supplied design still decides.",
	],
	[
		"better-ui",
		"## Exact values, optional polish",
		"For a templated surface, test the [Anti-Slop cues](skill://better-interface/references/anti-slop.md). For a specific finish or change in emphasis, use [steering](skill://better-interface/references/steering.md).",
	],
] as const;

function addPointers(docs: Map<string, Buffer>): void {
	for (const [skill, heading, pointer] of POINTERS) {
		const file = `skills/${skill}/SKILL.md`;
		const text = docs.get(file)?.toString() ?? "";
		const anchor = `\n${heading}\n\n`;
		if (text.split(anchor).length !== 2) throw new Error(`Expected one "${heading}" in ${file}`);
		const hint = `${pointer} In Momo, load only the matching file with \`${VIEW} reference=<filename.md>\`.`;
		docs.set(file, Buffer.from(text.replace(anchor, `${anchor}${hint}\n\n`)));
	}
}

// Upstream ships only flat Markdown. Keep the hand-written references in place throughout sync.
function clearGenerated(pack: string): void {
	for (const [dir, keep] of [
		["skills", "better-interface"],
		["skills/better-interface", "references"],
	]) {
		for (const name of readdirSync(join(pack, dir))) {
			if (name !== keep) rmSync(join(pack, dir, name), { recursive: true, force: true });
		}
	}
}

export interface InterfacesPin {
	commit: string;
	version: string;
	curation: { kept: string[]; excluded: Record<string, string> };
}

export function syncInterfaces(source: string, root: string, { commit, version, curation }: InterfacesPin): void {
	if (!/^[0-9a-f]{40}$/.test(commit)) throw new Error("Expected a full jakubkrehel/skills commit SHA");
	const opts = { cwd: source, env: withoutGitSelectors(process.env) };
	const blob = (file: string) => execFileSync("git", ["cat-file", "blob", `${commit}:${file}`], opts);
	const plugin = JSON.parse(blob(".claude-plugin/plugin.json").toString());
	if (plugin.version !== version || plugin.license !== "MIT") {
		throw new Error(`Expected jakubkrehel/skills ${version} under MIT, found ${plugin.version} ${plugin.license}`);
	}
	const license = blob("LICENSE");
	assertMitLicense(license, "jakubkrehel/skills");
	const kept = new Set(curation.kept);
	const tree = execFileSync("git", ["ls-tree", "-rz", "--format=%(objectmode) %(path)", commit, "--", "skills"], opts)
		.toString()
		.split("\0")
		.filter(Boolean);
	const docs = new Map<string, Buffer>();
	const seen = new Set<string>();
	for (const entry of tree) {
		const [mode, file] = [entry.slice(0, 6), entry.slice(7)];
		const [, skill = "", rest = ""] = /^skills\/([^/]+)\/(.+)$/.exec(file) ?? [];
		if (mode !== "100644" || !skill) throw new Error(`Unexpected upstream file ${mode} ${file}; review it first`);
		if (skill in curation.excluded) {
			seen.add(skill);
			continue;
		}
		if (!kept.has(skill))
			throw new Error(`Upstream skill "${skill}" is new: keep or exclude it in the pin's curation`);
		seen.add(skill);
		if (rest === "agents/openai.yaml") continue;
		if (!/^[^/\\:]+\.md$/.test(rest)) throw new Error(`Unexpected file ${file} in a kept skill; review it first`);
		const bytes = blob(file);
		if (rest === "SKILL.md") {
			const name = /^---\n(?:[^\n]*\n)*?name: (\S+)\n/.exec(bytes.toString())?.[1];
			if (name !== skill) throw new Error(`${file} names itself "${name}"`);
		}
		docs.set(file, bytes);
	}
	const gone = [...kept, ...Object.keys(curation.excluded)].filter(skill => !seen.has(skill));
	if (gone.length) throw new Error(`Curated skills missing upstream: ${gone.join(", ")}`);
	const pack = join(root, "resources/momo-builtin/interfaces");
	addPointers(docs);
	for (const dir of ["skills", "skills/better-interface", GUIDES]) {
		if (!lstatSync(join(pack, dir)).isDirectory()) throw new Error(`Expected a real directory at ${dir}`);
	}
	const hash = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex");
	const hashes: Record<string, string> = { LICENSE: hash(license) };
	for (const guide of ["anti-slop.md", "product-context.md", "steering.md"]) {
		const file = `${GUIDES}/${guide}`;
		if (!lstatSync(join(pack, file)).isFile()) throw new Error(`Expected a regular file at ${file}`);
		hashes[file] = hash(readFileSync(join(pack, file)));
	}
	clearGenerated(pack);
	writeFileSync(join(root, "LICENSES/MIT-interfaces.txt"), license);
	for (const [file, bytes] of docs) {
		mkdirSync(dirname(join(pack, file)), { recursive: true });
		writeFileSync(join(pack, file), bytes);
		hashes[file] = hash(bytes);
	}
	writeFileSync(
		join(pack, "interfaces-manifest.json"),
		`${JSON.stringify({ commit, version, files: hashes }, null, "\t")}\n`,
	);
}

if (import.meta.main) {
	if (process.argv.includes("--check")) {
		execFileSync("bun", [join(ROOT, "scripts/skill-packs.ts"), "check", "interfaces"], { stdio: "inherit" });
	} else {
		const local = process.env.INTERFACES_SRC;
		const source = local || mkdtempSync(join(tmpdir(), "interfaces-src-"));
		try {
			if (!local)
				execFileSync(
					"git",
					["clone", "--bare", "--filter=blob:none", `https://github.com/${config.repo}`, source],
					{ env: withoutGitSelectors(process.env) },
				);
			syncInterfaces(source, ROOT, config);
			console.log(
				`Vendored ${config.curation.kept.length} interface skills from ${config.version} (${config.commit})`,
			);
		} finally {
			if (!local) rmSync(source, { recursive: true, force: true });
		}
	}
}
