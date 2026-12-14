/**
 * Regenerates the lists of Rust crates statically linked into the binaries Momo builds, one file per cargo
 * workspace (`WORKSPACES`): name, version, SPDX license expression, repository, and every distinct license/NOTICE
 * text those crates ship, reproduced once each.
 *
 *   bun scripts/gen-crate-notices.ts            every workspace
 *   bun scripts/gen-crate-notices.ts momo    one (`ai-memory`, `momo`, `shell`, `tauri`, `preview`)
 *
 * Needs `cargo` and network access (crate sources). Run it whenever a workspace's Cargo.lock changes, then run
 * `bun run gen:licenses` and commit both outputs. The committed files are the input of THIRD_PARTY_NOTICES.txt, which
 * the app ships: its sections 3 to 7 list every crate of every file and section 8 holds each license text once, so the
 * files themselves stay out of the package (scripts/package-mac.ts, electron-builder.win.yml).
 * `bun run licenses:check` (scripts/generate-third-party-notices.ts) fails when a file's Cargo.lock SHA-256 differs
 * from its workspace's Cargo.lock, or when the file does not read back (`parseCrateList`) to exactly what it says.
 *
 * Method: `cargo metadata --locked` for each release target (aarch64-apple-darwin, x86_64-pc-windows-msvc) from the
 * crates Momo builds. The set is the union of both targets' graphs, following normal dependency edges only:
 * build-only and dev dependencies are not linked and are skipped, as are proc-macro crates (they run at compile
 * time). A workspace's own crates are covered by the workspace's license. Texts are read from the downloaded crate
 * sources, so they are exactly what each crate ships.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { cargoEnv, cargoPath } from "./cargo";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const TARGETS = ["aarch64-apple-darwin", "x86_64-pc-windows-msvc"];
const LICENSE_FILE = /^(licen[sc]e|copying|notice|unlicense)(\.|-|_|$)/i;
const RULE = "=".repeat(78);
const THIN = "-".repeat(78);

interface MetaPackage {
	id: string;
	name: string;
	version: string;
	license: string | null;
	license_file: string | null;
	repository: string | null;
	manifest_path: string;
	source: string | null;
	targets: { kind: string[] }[];
}

interface MetaNode {
	id: string;
	deps: { pkg: string; dep_kinds: { kind: string | null }[] }[];
}

interface Metadata {
	packages: MetaPackage[];
	resolve: { nodes: MetaNode[] };
	workspace_members: string[];
}

interface Crate {
	name: string;
	version: string;
	license: string;
	repository: string;
	texts: string[];
}

/** A committed crate list: what `formatCrateList` writes and `parseCrateList` reads back. */
export interface CrateList {
	/** The lines above the crate table: the title, the Cargo.lock hash, the intro and the count. */
	preamble: string[];
	/** Each crate's `name version (license) repository` and the numbers (from 1, into `texts`) of the texts it ships. */
	crates: { entry: string; texts: number[] }[];
	/** The distinct license and notice texts, text n at index n - 1. */
	texts: string[];
	/** The crates whose package ships no license file, each `name version (license) repository`. */
	unlicensed: string[];
}

const CRATES_HEAD = "Crates: name version (SPDX license expression) repository [license text numbers below]";
const TEXTS_HEAD = "License and notice texts";
const UNLICENSED_HEAD = "Crates whose published package ships no license file";

/** The closing part of a list that has crates without a license file of their own. */
export function unlicensedNote(entries: string[]): string[] {
	return [
		UNLICENSED_HEAD,
		"",
		"The following crates declare the license shown in their Cargo.toml but their package carries no",
		"license text. The standard text of that license applies (Apache-2.0: LICENSES/Apache-2.0.txt",
		"beside THIRD_PARTY_NOTICES.txt; MIT: the MIT text in this file), with the copyright of the crate's",
		"authors as stated in the repository listed above.",
		"",
		...entries.map(entry => `- ${entry}`),
		"",
	];
}

/** The committed file of `list`: the crate table, each distinct text once, then the crates that ship none. */
export function formatCrateList(list: CrateList): string {
	const out = [
		...list.preamble,
		"",
		RULE,
		CRATES_HEAD,
		RULE,
		"",
		...list.crates.map(crate => `${crate.entry} [${crate.texts.join(",") || "none shipped"}]`),
		"",
		RULE,
		TEXTS_HEAD,
		RULE,
		"",
	];
	list.texts.forEach((text, index) => {
		out.push(`[${index + 1}]`, "", text, "", THIN, "");
	});
	if (list.unlicensed.length) out.push(...unlicensedNote(list.unlicensed));
	return `${out
		.join("\n")
		.replace(/\n{4,}/g, "\n\n\n")
		.trimEnd()}\n`;
}

/**
 * Reads a committed list back. Throws unless `formatCrateList` of the result is the file itself, so nothing in the file
 * (a crate, a text, a crate's text numbers) can be dropped or changed on the way into THIRD_PARTY_NOTICES.txt.
 */
export function parseCrateList(file: string): CrateList {
	const text = `${normalize(file)}\n`;
	const split = (from: string, mark: string): [string, string] => {
		const at = from.indexOf(mark);
		if (at < 0) throw new Error(`not a crate list: no "${mark.trim().split("\n")[1] ?? mark.trim()}"`);
		return [from.slice(0, at), from.slice(at + mark.length)];
	};
	const [preamble, rest] = split(text, `\n\n${RULE}\n${CRATES_HEAD}\n${RULE}\n\n`);
	const [table, tail] = split(rest, `\n\n${RULE}\n${TEXTS_HEAD}\n${RULE}\n\n`);
	// Text numbers start at 1.
	const crates = table.split("\n").map(line => {
		const match = /^(.+) \[(none shipped|[1-9]\d*(?:,[1-9]\d*)*)\]$/.exec(line);
		if (!match) throw new Error(`not a crate line: ${line}`);
		return { entry: match[1], texts: match[2] === "none shipped" ? [] : match[2].split(",").map(Number) };
	});
	// Every text is one some crate ships: a number no crate names would leave its text out of THIRD_PARTY_NOTICES.txt,
	// and a last text no crate names would be read as the end of the text before it.
	const used = new Set(crates.flatMap(crate => crate.texts));
	const count = Math.max(0, ...used);
	const unused = Array.from({ length: count }, (_, index) => index + 1).filter(id => !used.has(id));
	if (unused.length) throw new Error(`crate list: no crate ships text [${unused.join("], [")}]`);
	// Text n runs from its `[n]` to the rule before `[n + 1]`; the last one to the last rule (no unlicensed line has one).
	// No text holds the start of another numbered text or of the unlicensed part: a text past the last number would end
	// up inside the last text.
	const nextPart = new RegExp(`\\n\\n${THIN}\\n\\n(?:\\[\\d+\\]|${UNLICENSED_HEAD})\\n\\n`);
	const texts: string[] = [];
	let at = 0;
	for (let id = 1; id <= count; id++) {
		const head = `[${id}]\n\n`;
		if (!tail.startsWith(head, at)) throw new Error(`crate list: text [${id}] is not where it belongs`);
		const end = id < count ? tail.indexOf(`\n\n${THIN}\n\n[${id + 1}]\n\n`, at) : tail.lastIndexOf(`\n\n${THIN}\n`);
		if (end < at + head.length) throw new Error(`crate list: text [${id}] has no end`);
		const body = tail.slice(at + head.length, end);
		if (nextPart.test(body)) throw new Error(`crate list: text [${id}] runs into a text no crate ships`);
		texts.push(body);
		at = end + `\n\n${THIN}\n\n`.length;
	}
	const closing = tail.slice(at).trim();
	const unlicensed = closing
		? closing
				.split("\n")
				.filter(line => line.startsWith("- "))
				.map(line => line.slice(2))
		: [];
	const shipNone = crates.filter(crate => crate.texts.length === 0).map(crate => crate.entry);
	if (shipNone.join("\n") !== unlicensed.join("\n"))
		throw new Error("crate list: the unlicensed list is not the crates that ship no text");
	const list: CrateList = { preamble: preamble.split("\n"), crates, texts, unlicensed };
	if (formatCrateList(list) !== text) throw new Error("crate list does not read back to the same file");
	return list;
}

export interface Workspace {
	/** Folder of the cargo workspace, relative to the repository. */
	dir: string;
	/** The committed list, relative to the repository. */
	output: string;
	/** The manifest `cargo metadata` reads, relative to `dir`; absent: the workspace's own. */
	manifest?: string;
	/** The crates Momo builds; absent: every member of the workspace. */
	roots?: string[];
	/** The file's first line. */
	title(): string;
	/** The paragraph under the Cargo.lock hash. */
	intro(): string[];
}

const aiMemoryVersion = (): string =>
	(JSON.parse(readFileSync(join(ROOT, "native", "memory", "momo.json"), "utf8")) as { version: string }).version;

export const WORKSPACES = {
	"ai-memory": {
		dir: "native/memory",
		output: "LICENSES/ai-memory-dependencies.txt",
		manifest: "crates/ai-memory-cli/Cargo.toml",
		roots: ["ai-memory-cli"],
		title: () => `ai-memory ${aiMemoryVersion()} statically linked Rust crates`,
		intro: () => [
			`The ai-memory ${aiMemoryVersion()} binary Momo builds from native/memory (https://github.com/akitaonrails/ai-memory)`,
			"links the crates below. Set: normal dependencies of `ai-memory-cli` for aarch64-apple-darwin and",
			"x86_64-pc-windows-msvc, per native/memory/Cargo.lock; build-only and proc-macro crates are not linked. ai-memory's",
			"own workspace crates are under ai-memory's license (LICENSES/ai-memory-LICENSE). Generated by",
			"scripts/gen-crate-notices.ts; do not edit by hand.",
		],
	},
	momo: {
		dir: "native/momo",
		output: "LICENSES/momo-native-dependencies.txt",
		title: () => "Momo native binaries: statically linked Rust crates",
		intro: () => [
			"The binaries Momo builds from its own Rust source in native/momo (shipped under momo-bin/) link the",
			"crates below. Set: normal dependencies of every workspace crate for aarch64-apple-darwin and",
			"x86_64-pc-windows-msvc, per native/momo/Cargo.lock; build-only and proc-macro crates are not linked. The",
			"workspace's own crates are Momo's, under the Apache License, Version 2.0 (LICENSE). Generated by",
			"scripts/gen-crate-notices.ts; do not edit by hand.",
		],
	},
	shell: {
		dir: "native/momo/crates/shell",
		output: "LICENSES/momo-shell-dependencies.txt",
		title: () => "Momo's shell library and launcher: statically linked Rust crates",
		intro: () => [
			"The library (`shell_core`) and the macOS rollback launcher (`momo-launcher`) Momo builds from its own Rust",
			"source in native/momo/crates/shell link the crates below; the Tauri shell links the library too.",
			"No CEF or Chromium is part of them. Set: normal dependencies of every workspace crate for aarch64-apple-darwin",
			"and x86_64-pc-windows-msvc, per native/momo/crates/shell/Cargo.lock; build-only and proc-macro crates are not",
			"linked. The workspace's own crates are Momo's, under the Apache License, Version 2.0 (LICENSE). Generated by",
			"scripts/gen-crate-notices.ts; do not edit by hand.",
		],
	},
	tauri: {
		dir: "native/momo/crates/tauri-shell",
		output: "LICENSES/momo-tauri-dependencies.txt",
		roots: ["momo-tauri-shell"],
		title: () => "Momo's Tauri shell: statically linked Rust crates",
		intro: () => [
			"The Tauri 2 shell and rollback launcher Momo builds from native/momo/crates/tauri-shell link the",
			"crates below. The OS supplies WKWebView or WebView2; no CEF runtime is part of this shell.",
			"Set: normal dependencies of momo-tauri-shell for aarch64-apple-darwin and x86_64-pc-windows-msvc,",
			"per its Cargo.lock; build-only and proc-macro crates are not linked. The workspace's own crates are",
			"Momo's, under the Apache License, Version 2.0 (LICENSE). Generated by scripts/gen-crate-notices.ts;",
			"do not edit by hand.",
		],
	},
	preview: {
		dir: "native/momo/crates/shell-preview",
		output: "LICENSES/momo-preview-dependencies.txt",
		roots: ["momo-shell-preview"],
		title: () => "Momo's Preview driver: statically linked Rust crates",
		intro: () => [
			"The Preview driver from native/momo/crates/shell-preview links the crates below. Its separate browser",
			"runtime carries its own notices; this list covers the Rust driver only. Set: normal dependencies of",
			"momo-shell-preview for aarch64-apple-darwin and x86_64-pc-windows-msvc, per its Cargo.lock; build-only",
			"and proc-macro crates are not linked. The workspace's own crates are Momo's, under the Apache License,",
			"Version 2.0 (LICENSE). Generated by scripts/gen-crate-notices.ts; do not edit by hand.",
		],
	},
} satisfies Record<string, Workspace>;

export type WorkspaceName = keyof typeof WORKSPACES;

/** SHA-256 of a workspace's Cargo.lock with line endings normalized: what its committed crate list is made for. */
export function lockHash(workspace: Workspace): string {
	return createHash("sha256")
		.update(readFileSync(join(ROOT, workspace.dir, "Cargo.lock"), "utf8").replace(/\r\n?/g, "\n"))
		.digest("hex");
}

/**
 * The committed crate list of `name`, read back; throws when it was made for another title (a version it names) or
 * another Cargo.lock, or does not read back exactly (`parseCrateList`).
 */
export function committedCrateList(name: WorkspaceName): CrateList {
	const workspace: Workspace = WORKSPACES[name];
	const text = readFileSync(join(ROOT, workspace.output), "utf8").replace(/\r\n?/g, "\n").trim();
	if (!text.startsWith(workspace.title()) || !text.includes(`Cargo.lock SHA-256: ${lockHash(workspace)}`)) {
		throw new Error(
			`${workspace.output} is not for ${workspace.dir} with its current Cargo.lock: run bun scripts/gen-crate-notices.ts ${name} (needs cargo and network).`,
		);
	}
	return parseCrateList(text);
}

function run(cmd: string, args: string[], cwd?: string): string {
	return execFileSync(cmd, args, {
		cwd,
		env: cargoEnv(cmd),
		encoding: "utf8",
		maxBuffer: 256 * 1024 * 1024,
		stdio: ["ignore", "pipe", "inherit"],
	});
}

const normalize = (text: string): string => text.replace(/\r\n?/g, "\n").trim();

function linked(meta: Metadata, workspace: Workspace): Map<string, MetaPackage> {
	const byId = new Map(meta.packages.map(pkg => [pkg.id, pkg]));
	const nodes = new Map(meta.resolve.nodes.map(node => [node.id, node]));
	const stack = workspace.roots
		? workspace.roots.map(root => {
				const start = meta.packages.find(pkg => pkg.name === root && pkg.source === null);
				if (!start) throw new Error(`${workspace.dir}: ${root} not found`);
				return start.id;
			})
		: [...meta.workspace_members];
	const seen = new Map<string, MetaPackage>();
	while (stack.length) {
		const id = stack.pop() as string;
		if (seen.has(id)) continue;
		const pkg = byId.get(id);
		if (!pkg) continue;
		seen.set(id, pkg);
		for (const dep of nodes.get(id)?.deps ?? []) {
			if (dep.dep_kinds.some(kind => kind.kind === null)) stack.push(dep.pkg);
		}
	}
	return seen;
}

function texts(pkg: MetaPackage): string[] {
	const dir = dirname(pkg.manifest_path);
	const files = readdirSync(dir)
		.filter(name => LICENSE_FILE.test(name))
		.sort();
	if (pkg.license_file && !files.includes(pkg.license_file) && existsSync(join(dir, pkg.license_file))) {
		files.push(pkg.license_file);
	}
	return files.map(name => normalize(readFileSync(join(dir, name), "utf8"))).filter(text => text.length > 0);
}

function generate(workspace: Workspace, cargo: string): void {
	const crates = new Map<string, Crate>();
	const members = new Set<string>();
	for (const target of TARGETS) {
		const meta = JSON.parse(
			run(
				cargo,
				[
					"metadata",
					"--locked",
					"--format-version",
					"1",
					"--filter-platform",
					target,
					...(workspace.manifest ? ["--manifest-path", workspace.manifest] : []),
				],
				join(ROOT, workspace.dir),
			),
		) as Metadata;
		for (const pkg of linked(meta, workspace).values()) {
			if (pkg.source === null) {
				members.add(pkg.name);
				continue;
			}
			if (pkg.targets.some(t => t.kind.includes("proc-macro"))) continue;
			const key = `${pkg.name}@${pkg.version}`;
			if (crates.has(key)) continue;
			crates.set(key, {
				name: pkg.name,
				version: pkg.version,
				license: pkg.license ?? "UNKNOWN",
				repository: pkg.repository ?? "(none declared)",
				texts: texts(pkg),
			});
		}
	}

	const list = [...crates.values()].sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
	const textIds = new Map<string, number>();
	for (const crate of list) {
		for (const text of crate.texts) if (!textIds.has(text)) textIds.set(text, textIds.size + 1);
	}
	const flagged = list.filter(crate => crate.texts.length === 0);
	for (const crate of flagged)
		console.warn(`no license file shipped: ${crate.name}@${crate.version} (${crate.license})`);

	const entry = (crate: Crate): string => `${crate.name} ${crate.version} (${crate.license}) ${crate.repository}`;
	const output = join(ROOT, workspace.output);
	writeFileSync(
		output,
		formatCrateList({
			preamble: [
				workspace.title(),
				"",
				`Cargo.lock SHA-256: ${lockHash(workspace)}`,
				"",
				...workspace.intro(),
				"",
				`${list.length} crates, ${textIds.size} distinct license/notice texts.`,
			],
			crates: list.map(crate => ({
				entry: entry(crate),
				texts: crate.texts.map(text => textIds.get(text) as number),
			})),
			texts: [...textIds.keys()],
			unlicensed: flagged.map(entry),
		}),
	);
	console.log(
		`Wrote ${output}: ${list.length} crates, ${textIds.size} texts, ${flagged.length} without license file.`,
	);
	console.log(`Workspace crates skipped: ${[...members].sort().join(", ")}`);
}

if (import.meta.main) {
	const asked = process.argv.slice(2);
	const names = asked.length ? asked : Object.keys(WORKSPACES);
	for (const name of names) {
		if (!(name in WORKSPACES)) {
			console.error(`gen-crate-notices: no workspace "${name}" (${Object.keys(WORKSPACES).join(", ")}).`);
			process.exit(1);
		}
		const workspace = WORKSPACES[name as WorkspaceName];
		const cargo = cargoPath(join(ROOT, workspace.dir));
		if (!cargo) {
			console.error("gen-crate-notices: Rust is not installed (no `cargo` on PATH or in ~/.cargo/bin).");
			process.exit(1);
		}
		generate(workspace, cargo);
	}
}
