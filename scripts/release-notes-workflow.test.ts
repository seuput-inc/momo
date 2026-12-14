import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { publishedReleaseSummary } from "../src/shared/release-summary";

const ROOT = join(import.meta.dirname, "..");
const release = readFileSync(join(ROOT, ".github/workflows/release.yml"), "utf8");

/** The omp requirement line release.yml appends to the published notes, for `version`. */
function footer(version: string) {
	const format = /printf '(\\n---\\n\\n[^']*omp \*\*%s\*\*[^']*)' "\$MIN_OMP" >> notes\/notes\.md/.exec(release)?.[1];
	expect(format, "release.yml's omp requirement printf").toBeDefined();
	return (format ?? "").replaceAll("\\n", "\n").replace("%s", version);
}

describe("release.yml omp requirement in the release notes", () => {
	it("names omp's minimum in one line that treats every agent backend alike", () => {
		const line = footer("19.2.0").trim();
		expect(line).toBe("---\n\nRequires omp **19.2.0** or newer for OMP accounts (`omp update`).");
		for (const word of ["optional", "adapter", "out of the box", "Provider CLIs", "Direct LLM"])
			expect(line).not.toContain(word);
	});

	it("never becomes What's New's summary of a change", () => {
		const append = footer("19.2.0");
		expect(publishedReleaseSummary(`한국어만.\n${append}`)).toEqual({ ko: "한국어만.", en: "" });
		expect(publishedReleaseSummary(`첫 문장.\n\n---\n\nFirst sentence.\n${append}`)).toEqual({
			ko: "첫 문장.",
			en: "First sentence.",
		});
	});
});
