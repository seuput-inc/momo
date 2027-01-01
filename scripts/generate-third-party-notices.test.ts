import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import {
	committedCrateList,
	formatCrateList,
	parseCrateList,
	WORKSPACES,
	type WorkspaceName,
} from "./gen-crate-notices";
import { CRATE_TEXTS_HEADING, licenseText } from "./generate-third-party-notices";

it("collects bundled third-party notices alongside the package license", () => {
	const dir = mkdtempSync(path.join(tmpdir(), "package-notices-"));
	writeFileSync(path.join(dir, "LICENSE"), "Package license");
	writeFileSync(path.join(dir, "THIRD_PARTY_NOTICES"), "Bundled code");
	writeFileSync(path.join(dir, "third-party-notice.txt"), "Additional attribution");
	writeFileSync(path.join(dir, "THIRD_PARTY_NOTICES_GENERATOR.js"), "Unrelated script");

	expect(licenseText(dir)).toBe("Package license\n\nBundled code\n\nAdditional attribution");
});

// THIRD_PARTY_NOTICES.txt holds the five Rust crate lists the app no longer carries beside it: every crate in its own
// binary's section, each license text once in section 8.
const root = path.join(import.meta.dirname, "..");
const RULE = "=".repeat(78);
const THIN = "-".repeat(78);
const names = Object.keys(WORKSPACES) as WorkspaceName[];
const committed = (name: WorkspaceName) => readFileSync(path.join(root, WORKSPACES[name].output), "utf8");

/**
 * The entries of section 8 that are `text`: its `[n]` line, a blank line, the text, a blank line, the rule. Not the same
 * words inside a longer text (an MIT license whose copyright line ends in "]", then the bare terms another crate ships).
 */
function entries(section: string, text: string): number {
	const body = `\n\n${text}\n\n${THIN}\n`;
	let found = 0;
	for (let at = section.indexOf(body); at >= 0; at = section.indexOf(body, at + 1)) {
		if (/\n\[\d+\]$/.test(section.slice(Math.max(0, at - 12), at))) found++;
	}
	return found;
}

describe("the committed crate lists", () => {
	// Exercise missing and unreferenced texts independently of which crates share a license in Cargo.lock.
	const numbered = formatCrateList({
		preamble: ["Test crate list"],
		crates: [
			{ entry: "first", texts: [1, 2] },
			{ entry: "second", texts: [1, 3] },
			{ entry: "third", texts: [1, 3] },
		],
		texts: ["Common license", "First notice", "Shared notice"],
		unlicensed: [],
	});

	it("read back to the very files", () => {
		for (const name of names) expect(formatCrateList(committedCrateList(name)), name).toBe(committed(name));
	});

	it("refuse a list that does not read back to the file", () => {
		const last = numbered.lastIndexOf("\n[3]\n");
		expect(last).toBeGreaterThan(0);
		// The last text gone: a crate still names it.
		expect(() => parseCrateList(`${numbered.slice(0, last)}\n`)).toThrow(/crate list/);
		// A crate naming a text the list lacks.
		expect(() => parseCrateList(numbered.replace(" [1,2]", " [1,2,4]"))).toThrow(/crate list/);
	});

	it("refuse a text number that is not one of the list's texts", () => {
		// Numbers start at 1: a [0] would name no text at all.
		expect(() => parseCrateList(numbered.replace(" [1,2]", " [0,1,2]"))).toThrow(/crate line/);
	});

	it("refuse a text no crate ships, in the middle or at the end", () => {
		expect(parseCrateList(numbered.replace(" [1,3]", " [1]")).texts).toHaveLength(3);
		expect(() => parseCrateList(numbered.replace(" [1,2]", " [1]"))).toThrow(/no crate ships text \[2\]/);
		// Without a crate naming it, the last text would otherwise be read as the end of [2].
		expect(() => parseCrateList(numbered.replaceAll(" [1,3]", " [1]"))).toThrow(/\[2\]/);
		// The same for a numbered text after the last one.
		expect(() => parseCrateList(`${numbered}\n[4]\n\nUnshipped text\n\n${THIN}\n`)).toThrow(/\[3\]/);
	});

	it("refuse an unlicensed list that differs from the crates that ship no text", () => {
		const file = committed("shell");
		const first = /\n- .+\n/.exec(file)?.[0] ?? "";
		expect(first).not.toBe("");
		expect(() => parseCrateList(file.replace(first, "\n"))).toThrow(/ship no text/);
	});
});

describe("THIRD_PARTY_NOTICES.txt", () => {
	const notices = readFileSync(path.join(root, "THIRD_PARTY_NOTICES.txt"), "utf8");
	const lists = names.map(name => committedCrateList(name));
	const textsAt = notices.indexOf(`${RULE}\n${CRATE_TEXTS_HEADING}\n${RULE}\n`);
	const texts = notices.slice(textsAt);

	it("holds each license text of the Rust crates once", () => {
		expect(textsAt).toBeGreaterThan(0);
		const distinct = new Set(lists.flatMap(list => list.texts));
		expect(texts).toContain(`\n${distinct.size} distinct texts.\n`);
		for (const text of distinct) expect(entries(texts, text)).toBe(1);
	});

	it("lists every crate of every binary in its own section with the texts it ships", () => {
		const starts = [3, 4, 5, 6, 7].map(section => notices.indexOf(`${RULE}\n${section}. Rust crates linked into `));
		for (const [index, list] of lists.entries()) {
			expect(starts[index], names[index]).toBeGreaterThan(0);
			const section = notices.slice(starts[index], starts[index + 1] ?? textsAt);
			expect(section).toContain(`\n${list.preamble.join("\n")}\n`);
			for (const crate of list.crates) {
				const line = section.split("\n").filter(row => row.startsWith(`${crate.entry} [`));
				expect(line, crate.entry).toHaveLength(1);
				const numbers = /\[([\d,]*|none shipped)\]$/.exec(line[0])?.[1] ?? "";
				const global = numbers === "none shipped" ? [] : numbers.split(",").map(Number);
				expect(global, crate.entry).toHaveLength(crate.texts.length);
				global.forEach((number, at) => {
					expect(texts, `${crate.entry} [${number}]`).toContain(
						`\n[${number}]\n\n${list.texts[crate.texts[at] - 1]}\n\n${THIN}\n`,
					);
				});
			}
			for (const entry of list.unlicensed) expect(section).toContain(`\n- ${entry}\n`);
		}
	});
});
