import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { formatWorkspace, parseFormatRequest } from "./workspace-format";

let dir: string;
let root: string;
let store: string;

beforeEach(() => {
	dir = mkdtempSync(join(tmpdir(), "workspace-format-"));
	root = join(dir, "ws");
	store = join(dir, "formatter-trust.json");
	mkdirSync(join(root, ".momo"), { recursive: true });
	mkdirSync(join(root, "tools"), { recursive: true });
	writeFileSync(join(root, "README.md"), "# Title\r\n");
});

afterEach(() => {
	rmSync(dir, { recursive: true, force: true });
});

const windows = process.platform === "win32";

/** A formatter script in the workspace; `marker` is a file it touches when it runs. */
function script(name: string, unix: string, win: string): string {
	if (windows) {
		writeFileSync(join(root, "tools", `${name}.cmd`), `@echo off\r\n${win}\r\n`);
		return `./tools/${name}.cmd`;
	}
	const file = join(root, "tools", `${name}.sh`);
	writeFileSync(file, `#!/bin/sh\n${unix}\n`);
	chmodSync(file, 0o755);
	return `./tools/${name}.sh`;
}

function configure(command: string[], onSave = false): void {
	writeFileSync(
		join(root, ".momo", "formatters.json"),
		JSON.stringify({ formatters: [{ extensions: [".md"], command, onSave }] }),
	);
}

async function inspect(path = "README.md") {
	const result = await formatWorkspace(root, { action: "inspect", path }, store);
	if (!result.ok || result.action !== "inspect") throw new Error(JSON.stringify(result));
	return result;
}

describe("the Files editor's formatter", () => {
	it("refuses a request that is not one", () => {
		expect(parseFormatRequest({ action: "inspect", path: "" })).toBeNull();
		expect(parseFormatRequest({ action: "trust", path: "a.md", digest: "x" })).toBeNull();
		expect(parseFormatRequest({ action: "format", path: "a.md", digest: "a".repeat(64) })).toBeNull();
		expect(parseFormatRequest({ action: "run", path: "a.md" })).toBeNull();
		expect(parseFormatRequest({ action: "trust", path: "a.md", digest: "A".repeat(64) })).toBeNull();
		expect(parseFormatRequest({ action: "format", path: "a.md", digest: "a".repeat(64), content: "x" })).toEqual({
			action: "format",
			path: "a.md",
			digest: "a".repeat(64),
			content: "x",
		});
	});

	it("runs a repository's command only after the person allowed exactly that config here", async () => {
		const marker = join(dir, "ran");
		const program = script("fmt", `touch '${marker}'\ntr a-z A-Z`, `echo ran> "${marker}"\r\nmore`);
		configure([program]);
		const shown = await inspect();
		expect(shown).toMatchObject({ configured: true, command: [program], trusted: false, onSave: false });
		const digest = shown.digest as string;

		const refused = await formatWorkspace(
			root,
			{ action: "format", path: "README.md", digest, content: "a\n" },
			store,
		);
		expect(refused).toMatchObject({ ok: false, code: "untrusted" });
		expect(existsSync(marker)).toBe(false);

		expect(await formatWorkspace(root, { action: "trust", path: "README.md", digest }, store)).toEqual({
			ok: true,
			action: "trust",
		});
		expect((await inspect()).trusted).toBe(true);
		const formatted = await formatWorkspace(
			root,
			{ action: "format", path: "README.md", digest, content: "abc\n" },
			store,
		);
		expect(formatted).toMatchObject({ ok: true, action: "format", changed: true, formatter: program });
		if (!windows) expect(formatted).toMatchObject({ content: "ABC\n" });
		expect(existsSync(marker)).toBe(true);
		// Formatting never writes the file.
		expect(readFileSync(join(root, "README.md"), "utf8")).toBe("# Title\r\n");

		// The repository changes its command: asked again.
		configure([program, "--other"]);
		const stale = await formatWorkspace(root, { action: "format", path: "README.md", digest, content: "a\n" }, store);
		expect(stale).toMatchObject({ ok: false, code: "changed" });
		expect((await inspect()).trusted).toBe(false);
	});

	it("names each way a formatter fails, and changes nothing", async () => {
		const cases: Array<[string, string, string, string]> = [
			["exit", "echo broken >&2; exit 2", "echo broken 1>&2\r\nexit /b 2", "failed"],
			["empty", "exit 0", "exit /b 0", "bad_output"],
		];
		for (const [name, unix, win, code] of cases) {
			configure([script(name, unix, win)]);
			const { digest } = await inspect();
			await formatWorkspace(root, { action: "trust", path: "README.md", digest: digest as string }, store);
			const result = await formatWorkspace(
				root,
				{ action: "format", path: "README.md", digest: digest as string, content: "keep\n" },
				store,
			);
			expect(result, name).toMatchObject({ ok: false, code });
			expect(readFileSync(join(root, "README.md"), "utf8")).toBe("# Title\r\n");
		}
	});

	it("formats nothing outside the tab's folder and nothing without one", async () => {
		configure([script("cat", "cat", "more")]);
		const { digest } = await inspect();
		await formatWorkspace(root, { action: "trust", path: "README.md", digest: digest as string }, store);
		writeFileSync(join(dir, "outside.md"), "x");
		for (const path of ["../outside.md", join(dir, "outside.md")]) {
			expect(
				await formatWorkspace(root, { action: "format", path, digest: digest as string, content: "x" }, store),
				path,
			).toMatchObject({ ok: false, code: "path_refused" });
		}
		expect(await formatWorkspace(null, { action: "inspect", path: "README.md" }, store)).toMatchObject({
			ok: false,
			code: "no_workspace",
		});
	});

	it("reports a config it cannot read and none at all apart", async () => {
		expect(await inspect()).toMatchObject({ configured: false, trusted: false });
		writeFileSync(
			join(root, ".momo", "formatters.json"),
			'{"formatters":[{"extensions":[".md"],"command":"sh -c x"}]}',
		);
		expect(await formatWorkspace(root, { action: "inspect", path: "README.md" }, store)).toMatchObject({
			ok: false,
			code: "bad_config",
		});
	});
});
