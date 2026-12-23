/**
 * The background-job footer the bash and eval cards strip (BashRenderer.tsx
 * `stripBackgroundNotice`) against stock: every notice stock's own
 * `formatBackgroundNotice` (pi-coding-agent/src/tools/details/bash.ts) writes comes off exactly
 * as stock's `stripTrailingNotice` (pi-coding-agent/src/tools/output-meta-format.ts) removes it.
 * Stock's matcher is inline in its card (ui/tools/bash.tsx `stripNotices`), and the renderer
 * cannot import stock: both run in Bun over the same texts. The other notices stock appends
 * (wall time, timeout clamp, exit code, the raw-output footer) come off the card's output too
 * (`parseBashResult`), as stock's own formatters word them.
 */
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import { bunBin } from "../../../../../scripts/test-bun";

const stockModules = path.join(os.homedir(), ".bun/install/global/node_modules");
const stockRoot = path.join(stockModules, "@oh-my-pi/pi-coding-agent");
const renderer = path.resolve("src/renderer/components/tools/renderers/BashRenderer.tsx");

// Stock uses Bun/native modules, which cannot execute in Vitest's Node worker.
describe.skipIf(!fs.existsSync(stockRoot))("background notice against stock", () => {
	it("strips every notice stock writes, exactly as stock strips it", () => {
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-stock-bg-notice-"));
		try {
			fs.symlinkSync(stockModules, path.join(dir, "node_modules"), "junction");
			const script = `
import assert from "node:assert/strict";
import * as bash from "@oh-my-pi/pi-coding-agent/tools/details/bash";
import { formatRawOutputNotice, stripTrailingNotice } from "@oh-my-pi/pi-coding-agent/tools/output-meta-format";
import { parseBashResult, stripBackgroundNotice } from ${JSON.stringify(renderer)};
const { formatBackgroundNotice, formatExitCodeNotice, formatWallTimeNotice } = bash;
const bodies = ["", "server ready", "a\\nb\\n", "started\\n\\n", "  indented"];
for (const id of ["bg_1", "bg-7", "ev_2"]) {
	for (const timeout of [undefined, 1, 30, 300]) {
		const notice = formatBackgroundNotice(id, timeout);
		for (const body of bodies) {
			const text = body ? body + (body.endsWith("\\n") ? "" : "\\n") + notice : notice;
			assert.equal(stripBackgroundNotice(text, id), stripTrailingNotice(text, notice), JSON.stringify(text));
		}
	}
}
// Another job's notice, or a notice that is not the last line, stays as stock leaves it.
for (const text of [
	"x\\n" + formatBackgroundNotice("bg_10", 30),
	formatBackgroundNotice("bg_1", 30) + "\\nmore output",
]) {
	assert.equal(stripBackgroundNotice(text, "bg_1"), text);
}
// The notices stock's bash tool appends (tools/bash.ts \`#buildCompletedResult\`), in its order, and the byte cap's
// raw-output footer, around a body: the card shows the body and says the rest from \`details\`.
const details = { exitCode: 2, wallTimeMs: 1234, timeoutSeconds: 5, requestedTimeoutSeconds: 999, artifactId: "42" };
const exit = formatExitCodeNotice(2);
// Before the bracketed notices, tools/bash.ts kept formatTimeoutClampNotice private.
const clamp = exit === "Command exited with code 2"
	? "Timeout clamped to 5s (requested 999s; global tools.maxTimeout ceiling 5s)."
	: bash.formatTimeoutClampNotice(999, 5);
const notices = [formatWallTimeNotice(1234), clamp].join("\\n");
const raw = formatRawOutputNotice("42");
for (const body of ["server ready", "a\\nb"]) {
	for (const text of [
		\`\${body}\n\n\${notices}\n\n\${exit}\n\${raw}\`,
		\`\${body}\n\${raw}\n\n\${notices}\n\n\${exit}\`,
	]) {
		const parsed = parseBashResult({ content: [{ type: "text", text }], details });
		assert.equal(parsed.output, body, JSON.stringify(text));
		assert.equal(parsed.exitCode, 2);
		assert.equal(parsed.artifactId, "42");
		assert.deepEqual(parsed.clamped, { timeout: 5, requested: 999 });
	}
}
console.log("stock background notice assertions passed");
`;
			fs.writeFileSync(path.join(dir, "check.ts"), script);
			expect(
				execFileSync(bunBin(), [path.join(dir, "check.ts")], {
					encoding: "utf8",
					env: { ...process.env, PI_CODING_AGENT_DIR: dir },
					timeout: 30_000,
				}),
			).toContain("stock background notice assertions passed");
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});
});
