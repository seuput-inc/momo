import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { expect, it, vi } from "vitest";
import registry from "../../resources/momo-builtin/builtin-packs.json";
import { builtinPackDirs } from "./builtin-packs";
import { core } from "./core/process";

it("gets each launch root from core discovery and picks up managed updates on the next spawn", async () => {
	const bundled = path.resolve(__dirname, "../../resources/momo-builtin");
	const userData = fs.mkdtempSync(path.join(os.tmpdir(), "momo-builtin-packs-"));
	const managed = path.join(userData, "builtin-skill-packs");
	try {
		for (const pack of registry.packs) {
			expect(fs.existsSync(path.join(bundled, pack.config)), pack.config).toBe(true);
			const manifest = JSON.parse(fs.readFileSync(path.join(bundled, pack.manifest), "utf8"));
			const dir = path.join(managed, pack.id);
			fs.mkdirSync(dir, { recursive: true });
			fs.writeFileSync(
				path.join(dir, path.basename(pack.manifest)),
				JSON.stringify({
					...manifest,
					commit: "updated",
					version: pack.id === "matt" ? manifest.version : "9999.0.0",
				}),
			);
			if (pack.id === "matt") {
				fs.writeFileSync(
					path.join(dir, ".momo-pack-meta.json"),
					JSON.stringify({ bundledCommit: manifest.commit }),
				);
			}
		}

		const first = await builtinPackDirs(bundled, userData);
		for (const id of ["pstack", "ecc", "ponytail", "interfaces", "matt"] as const) {
			expect(first(id)).toBe(path.join(managed, id));
		}

		fs.unlinkSync(path.join(managed, "matt", ".momo-pack-meta.json"));
		const linked = path.join(managed, "ecc");
		fs.renameSync(linked, path.join(userData, "outside"));
		fs.symlinkSync(path.join(userData, "outside"), linked, "junction");
		const next = await builtinPackDirs(bundled, userData);
		expect(next("ecc")).toBe(path.join(bundled, "ecc"));
		expect(next("matt")).toBe(path.join(bundled, "matt"));
		expect(next("ponytail")).toBe(path.join(managed, "ponytail"));
	} finally {
		fs.rmSync(userData, { recursive: true, force: true });
	}
});

it("falls back to bundled roots when the core lookup fails", async () => {
	const call = vi.spyOn(core(), "call").mockRejectedValueOnce(new Error("core exited"));
	try {
		const dir = await builtinPackDirs("/builtin", "");
		expect(dir("pstack")).toBe(path.join("/builtin", "pstack"));
		expect(dir("ponytail")).toBe(path.join("/builtin", "ponytail"));
		expect(call.mock.calls).toEqual([["ext.builtinPackDirs", { builtinDir: "/builtin", userDataDir: undefined }]]);
	} finally {
		call.mockRestore();
	}
});
