import { createHash } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, sep } from "node:path";
import { expect, it } from "vitest";
import { gitSync, initRepo } from "../../../e2e/fixture/test-repos";
import desktop from "../../../native/momo/crates/agentctl/src/agentctl/service/desktop_tools.json";
import pin from "../../../resources/momo-builtin/interfaces/interfaces-config.json";
import manifest from "../../../resources/momo-builtin/interfaces/interfaces-manifest.json";
import { syncInterfaces } from "../../../scripts/sync-interfaces";

const ROOT = join(__dirname, "../../..");
const BUILTIN = join(ROOT, "resources/momo-builtin");
const PACK = "resources/momo-builtin/interfaces";
const LICENSE = "LICENSES/MIT-interfaces.txt";
const REFERENCES = "skills/better-interface/references";
const APACHE = "LICENSES/impeccable-LICENSE";

function packFiles(root: string): string[] {
	const pack = join(root, PACK);
	return readdirSync(pack, { recursive: true, withFileTypes: true })
		.filter(entry => !entry.isDirectory())
		.map(entry => {
			expect(entry.isFile(), entry.name).toBe(true);
			return relative(pack, join(entry.parentPath, entry.name)).split(sep).join("/");
		})
		.sort();
}

it("ships the kept skills' Markdown only, with the bytes and license recorded at the pin", () => {
	expect(pin.repo).toBe("jakubkrehel/skills");
	expect(pin.commit).toMatch(/^[0-9a-f]{40}$/);
	expect(manifest).toMatchObject({ commit: pin.commit, version: pin.version });
	const files = packFiles(ROOT);
	expect(files).toEqual(
		["interfaces-config.json", "interfaces-manifest.json", ...Object.keys(manifest.files)]
			.filter(file => file !== "LICENSE")
			.sort(),
	);
	expect(files.filter(file => file.startsWith("skills/")).every(file => file.endsWith(".md"))).toBe(true);
	expect(readdirSync(join(ROOT, PACK, "skills")).sort()).toEqual([...pin.curation.kept].sort());
	for (const [file, hash] of Object.entries(manifest.files)) {
		const bytes = readFileSync(join(ROOT, file === "LICENSE" ? LICENSE : join(PACK, file)));
		expect(createHash("sha256").update(bytes).digest("hex"), file).toBe(hash);
	}
});

it("keeps the three guides behind links from existing skills and out of the skill list", () => {
	const read = (file: string) => readFileSync(join(ROOT, PACK, file), "utf8");
	const guides = ["anti-slop.md", "product-context.md", "steering.md"];
	expect(readdirSync(join(ROOT, PACK, REFERENCES)).sort()).toEqual(guides);
	const tool = desktop.hostTools.find(tool => tool.name === "momo_skill");
	const reference = desktop.arguments.momo_skill.properties.reference;
	expect(tool?.parameters.properties.reference).toEqual(reference);
	expect([...reference.enum].sort()).toEqual(guides);
	expect(tool?.parameters.required).not.toContain("reference");
	const visible = pin.curation.kept.filter(name => {
		const frontmatter = read(`skills/${name}/SKILL.md`).split("---\n")[1];
		expect(frontmatter).not.toMatch(/impeccable|references\/|momo_skill/i);
		return !frontmatter.includes("disable-model-invocation: true");
	});
	expect(visible).toEqual(pin.curation.kept.filter(name => name.startsWith("better-") || name === "build-design"));
	for (const [name, files] of Object.entries({
		"better-interface": guides,
		"build-design": ["product-context.md"],
		"better-ui": ["anti-slop.md", "steering.md"],
	})) {
		const body = read(`skills/${name}/SKILL.md`);
		const prefix = name === "better-interface" ? "" : "skill://better-interface/";
		for (const file of files) expect(body).toContain(`](${prefix}references/${file})`);
		expect(body).toContain("momo_skill action=view scope=builtin name=better-interface reference=");
	}
	for (const guide of guides) {
		const text = read(`${REFERENCES}/${guide}`);
		expect(text).toContain("Copyright 2025 Paul Bakaus. Apache-2.0.");
		expect(text).not.toMatch(/^---|^name:/m);
	}
});

it("ships the pinned Impeccable attribution and the verbatim upstream Apache license", () => {
	expect(pin.impeccable.repo).toBe("pbakaus/impeccable");
	expect(pin.impeccable.commit).toMatch(/^[0-9a-f]{40}$/);
	expect(
		createHash("sha256")
			.update(readFileSync(join(ROOT, APACHE)))
			.digest("hex"),
	).toBe("02bb8c3b4e70190e3986c0404ad2fd8d639b4f534252d82379cc1b502b6d1812");
	const notices = readFileSync(join(ROOT, "THIRD_PARTY_NOTICES.txt"), "utf8");
	expect(notices).toContain(
		`Impeccable ${pin.impeccable.version} (https://github.com/${pin.impeccable.repo}, commit ${pin.impeccable.commit})`,
	);
	expect(notices).toContain(`Copyright 2025 Paul Bakaus. Licensed under the Apache License, Version 2.0 (${APACHE})`);
});

it("shares no skill name with another built-in root: stock keeps one skill per name", () => {
	const elsewhere = [
		"skills",
		"pstack/skills",
		"ecc/skills",
		"formal/skills",
		"matt/skills",
		"ponytail/skills",
	].flatMap(dir => (existsSync(join(BUILTIN, dir)) ? readdirSync(join(BUILTIN, dir)) : []));
	expect(pin.curation.kept.filter(name => elsewhere.includes(name))).toEqual([]);
});

it("copies the kept skills' Markdown at the commit and refuses what the curation has not reviewed", async () => {
	const dir = mkdtempSync(join(tmpdir(), "interfaces-sync-"));
	const source = join(dir, "upstream");
	const output = join(dir, "output");
	await initRepo(source);
	const write = (file: string, text: string) => {
		mkdirSync(join(source, file, ".."), { recursive: true });
		writeFileSync(join(source, file), text);
	};
	const license = readFileSync(join(ROOT, LICENSE), "utf8").replace(/^Copyright .+$/m, "Copyright (c) 2027 Someone");
	write("LICENSE", license);
	write(".claude-plugin/plugin.json", JSON.stringify({ version: "2.0.0", license: "MIT" }));
	const headings = {
		"better-interface": "## 3. Recon before judgment",
		"better-ui": "## Exact values, optional polish",
		"build-design": "## 2. Map the design onto the project",
	};
	for (const [name, heading] of Object.entries(headings)) {
		write(
			`skills/${name}/SKILL.md`,
			`---\nname: ${name}\ndescription: Original.\n---\n\n${heading}\n\nOriginal body.\n`,
		);
	}
	write("skills/better-ui/icons.md", "# Icons\n");
	write("skills/better-ui/agents/openai.yaml", "policy: {}\n");
	write("skills/afk/SKILL.md", "---\nname: afk\ndescription: Away.\n---\n");
	write("skills/afk/run.sh", "echo excluded skills are never read\n");
	gitSync(source, "add", "-A");
	gitSync(source, "commit", "-qm", "upstream release");
	const curation = { kept: Object.keys(headings), excluded: { afk: "pstack autonomous-run" } };
	const sync = () =>
		syncInterfaces(source, output, { commit: gitSync(source, "rev-parse", "HEAD"), version: "2.0.0", curation });
	mkdirSync(join(output, "LICENSES"), { recursive: true });
	cpSync(join(ROOT, PACK, REFERENCES), join(output, PACK, REFERENCES), { recursive: true });
	writeFileSync(join(source, "skills/better-ui/icons.md"), "uncommitted local change");
	sync();
	const first = readFileSync(join(output, PACK, "interfaces-manifest.json"), "utf8");
	sync();
	expect(readFileSync(join(output, PACK, "interfaces-manifest.json"), "utf8")).toBe(first);
	for (const [name, heading] of Object.entries(headings)) {
		const text = readFileSync(join(output, PACK, `skills/${name}/SKILL.md`), "utf8");
		expect(text.startsWith(`---\nname: ${name}\ndescription: Original.\n---\n\n${heading}\n\n`)).toBe(true);
		expect(text.match(/momo_skill action=view/g)).toHaveLength(1);
		expect(text.endsWith("\n\nOriginal body.\n")).toBe(true);
	}
	expect(packFiles(output)).toEqual([
		"interfaces-manifest.json",
		"skills/better-interface/SKILL.md",
		`${REFERENCES}/anti-slop.md`,
		`${REFERENCES}/product-context.md`,
		`${REFERENCES}/steering.md`,
		"skills/better-ui/SKILL.md",
		"skills/better-ui/icons.md",
		"skills/build-design/SKILL.md",
	]);
	expect(readFileSync(join(output, PACK, "skills/better-ui/icons.md"), "utf8")).toBe("# Icons\n");
	expect(readFileSync(join(output, LICENSE), "utf8")).toBe(license);
	gitSync(source, "checkout", "--", ".");

	const guide = `${REFERENCES}/steering.md`;
	write(guide, "Unreviewed upstream reference");
	gitSync(source, "add", guide);
	gitSync(source, "commit", "-qm", "upstream reference collides with a local guide");
	expect(sync).toThrow(`Unexpected file ${guide}`);
	expect(readFileSync(join(output, PACK, guide))).toEqual(readFileSync(join(ROOT, PACK, guide)));
	gitSync(source, "rm", "-q", guide);
	write("skills/better-ui/tokens.json", "{}");
	gitSync(source, "add", "-A");
	gitSync(source, "commit", "-qm", "a file that is not Markdown");
	expect(sync).toThrow(/unexpected file skills\/better-ui\/tokens\.json/i);
	gitSync(source, "rm", "-q", "skills/better-ui/tokens.json");
	write("skills/better-forms/SKILL.md", "---\nname: better-forms\ndescription: Forms.\n---\n");
	gitSync(source, "add", "-A");
	gitSync(source, "commit", "-qm", "a new skill");
	expect(sync).toThrow(/"better-forms" is new/);
	gitSync(source, "rm", "-rq", "skills/better-forms", "skills/afk");
	gitSync(source, "commit", "-qm", "an excluded skill leaves upstream");
	expect(sync).toThrow(/missing upstream: afk/);
	write("skills/afk/SKILL.md", "---\nname: afk\n---\n");
	write("skills/better-ui/SKILL.md", "---\nname: better-ui\n---\n\n## Renamed upstream\n");
	gitSync(source, "add", "-A");
	gitSync(source, "commit", "-qm", "an upstream heading moves");
	expect(sync).toThrow(/Expected one .*optional polish/);
	expect(readFileSync(join(output, PACK, "interfaces-manifest.json"), "utf8")).toBe(first);
});
