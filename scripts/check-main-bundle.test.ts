import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeEach, expect, it } from "vitest";
import { SESSION_LIST_META } from "../src/renderer/web/session-list-preload";
import { bunBin } from "./test-bun";

// Exercise the production import scan (Bun.Transpiler) against an isolated, tiny build.
let root: string;
function put(name: string, content: string) {
	const file = join(root, name);
	mkdirSync(dirname(file), { recursive: true });
	writeFileSync(file, content);
}

const page = `<script type="module" src="./assets/web-entry.js"></script>
<meta name="${SESSION_LIST_META}" content="./assets/session-list-fixture.js">`;
const check = () => spawnSync(bunBin(), ["scripts/check-main-bundle.ts"], { cwd: root, encoding: "utf8" });

beforeEach(() => {
	root = mkdtempSync(join(tmpdir(), "momo-bundle-"));
	for (const name of ["scripts/check-main-bundle.ts", "src/renderer/web/session-list-preload.ts"]) {
		put(name, readFileSync(join(import.meta.dirname, "..", name), "utf8"));
	}
	put("src/renderer/App.tsx", "");
	put("out/preload/tauri.js", "(() => {})();");
	put("out/renderer/web.html", page);
	put("out/renderer/assets/web-entry.js", 'import("./main-start.js")');
	put("out/renderer/assets/main-start.js", 'import "./app.js"');
	put("out/renderer/assets/app.js", 'import("./parser.js")');
	put("out/renderer/assets/parser.js", '"codeFencedFenceSequence"');
	put("out/renderer/assets/session-list-fixture.js", "");
	put("out/renderer/assets/body.js", '"omp-transcript-canvas data-subagent-steer data-tool-body-placeholder"');
	for (const name of ["en", "ko", "pair-boot"]) put(`out/renderer/assets/${name}-fixture.js`, "");
	put(
		"out/renderer/assets/lazy.js",
		'"$ZodType Surface not found for message Corrupted zip or bug: unexpected signature"',
	);
});

afterEach(() => rmSync(root, { recursive: true, force: true }));

it("keeps Markdown out of the static app graph and out of modulepreloads regardless of the file name", () => {
	const lazy = check();
	expect(lazy.status, lazy.stderr).toBe(0);
	put("out/renderer/assets/app.js", 'import "./parser.js"');
	expect(check().stderr).toContain("first screen loads Markdown (parser.js)");
	put("out/renderer/assets/app.js", 'import("./parser.js")');
	put("out/renderer/web.html", `${page}<link rel="modulepreload" crossorigin href="./assets/parser.js">`);
	expect(check().stderr).toContain("first screen loads Markdown (parser.js)");
});

it("fails if the parser marker goes stale", () => {
	put("out/renderer/assets/parser.js", "");
	const missing = check();
	expect(missing.status).toBe(1);
	expect(missing.stderr).toContain("MARKDOWN_MARKER");
});

it("rejects a first screen over 1,435,000 bytes even with Markdown deferred", () => {
	put("out/renderer/assets/app.js", " ".repeat(1_435_000));
	const over = check();
	expect(over.status).toBe(1);
	expect(over.stderr).toContain("budget 1,435,000");
});

it.each([
	["ChatStream", "omp-transcript-canvas"],
	["SubagentTranscriptSheet", "data-subagent-steer"],
	["tool registry", "data-tool-body-placeholder"],
])("keeps %s out of both Home and the session list", (view, marker) => {
	put("out/renderer/assets/session-list-fixture.js", JSON.stringify(marker));
	expect(check().stderr).toContain(`session list loads ${view}`);
	put("out/renderer/assets/app.js", JSON.stringify(marker));
	expect(check().stderr).toContain(`first screen loads ${view}`);
});

it("follows a session list's static dependencies even if the page only names its entry", () => {
	put("out/renderer/assets/session-list-fixture.js", 'import "./body.js"');
	expect(check().stderr).toContain("session list loads ChatStream (body.js)");
});

it("counts only a locale's own imports and catches a renamed bilingual usage module", () => {
	const en = 'import "./shared.js"; export const text = "Account"';
	const ko = 'import "./shared.js"; export const text = "계정"';
	const shared = 'export const repo = "momo"';
	put("out/renderer/assets/session-list-fixture.js", 'import "./shared.js"');
	put("out/renderer/assets/en-fixture.js", en);
	put("out/renderer/assets/ko-fixture.js", ko);
	put("out/renderer/assets/shared.js", shared);
	const good = check();
	expect(good.status, good.stderr).toBe(0);
	const withList = ["web-entry", "main-start", "app", "session-list-fixture", "shared"].reduce(
		(sum, name) => sum + readFileSync(join(root, "out/renderer/assets", `${name}.js`)).byteLength,
		0,
	);
	expect(good.stdout).toContain(
		`en ${withList + Buffer.byteLength(en)} bytes, ko ${withList + Buffer.byteLength(ko)} bytes`,
	);
	put("out/renderer/assets/shared.js", 'export const entries = {"usageView.summary.accounts":"Accounts"}');
	expect(check().stderr).toContain("Both languages load the usage dictionary in shared.js");
});
