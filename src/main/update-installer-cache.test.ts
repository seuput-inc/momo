import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import * as fs from "node:fs";
import { createServer } from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, afterEach, beforeEach, expect, it } from "vitest";
import { hub } from "./core/hub";
import { core, stopCore } from "./core/process";

let root: string;
const setup = () => path.join(root, "pending", "momo-windows-setup.exe");
const lock = () => path.join(root, "momo-updater.lock");
beforeEach(() => {
	root = fs.mkdtempSync(path.join(os.tmpdir(), "momo-updater-"));
	fs.mkdirSync(path.join(root, "pending"));
});
afterEach(() => fs.rmSync(root, { recursive: true, force: true }));
afterAll(stopCore);

/** Exercise the real startup pass, including its cross-profile skip and cleanup log. */
async function prune(version: string): Promise<unknown> {
	await core().waitReady();
	const id = hub().nextId();
	const logged = Promise.withResolvers<unknown>();
	hub().open(
		id,
		"appUpdate",
		{ manual: true, mode: "automatic", userData: root, version },
		{
			item(item) {
				if (item.k === "log" && item.area === "download") logged.resolve(item.details);
			},
			ask(q) {
				throw new Error(q);
			},
			lost() {
				logged.reject(new Error("Updater closed during pruning"));
			},
		},
	);
	try {
		hub().call(id, "pruneCache", { root });
		return await logged.promise;
	} finally {
		hub().close(id);
	}
}

it("another process's pass skips the cache while one holds the lock, and runs once it ended", async () => {
	fs.writeFileSync(setup(), "setup");
	fs.writeFileSync(`${setup()}.version`, "1");
	const other = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], { stdio: "ignore" });
	try {
		expect(other.pid).toBeGreaterThan(0);
		fs.writeFileSync(lock(), JSON.stringify({ pid: other.pid, token: "profile-b" }));
		fs.utimesSync(lock(), new Date(0), new Date(0));
		expect(await prune("1")).toEqual({ event: "cache-prune-skipped", reason: "locked" });
		expect(fs.existsSync(setup())).toBe(true);
	} finally {
		const exited = once(other, "exit");
		other.kill();
		await exited;
	}
	expect(await prune("1")).toEqual({ event: "cache-pruned", files: 2, bytes: 6 });
	expect(fs.existsSync(lock())).toBe(false);
	expect(fs.readdirSync(path.dirname(setup()))).toEqual([]);
});

it.each([true, false])("keeps a download locked through its hash check (valid hash %s)", async valid => {
	const received = Promise.withResolvers<void>();
	const finish = Promise.withResolvers<void>();
	const server = createServer(async (_req, res) => {
		res.write("setup");
		received.resolve();
		await finish.promise;
		res.end(" bytes");
	});
	server.listen(0, "127.0.0.1");
	await once(server, "listening");
	try {
		const address = server.address();
		if (!address || typeof address === "string") throw new Error("Missing update mirror");
		const transfer = core().call("updateFeed.download", {
			id: 1,
			url: "https://api.github.test/asset",
			mirror: `http://127.0.0.1:${address.port}`,
			file: setup(),
			size: 11,
			sha512: createHash("sha512")
				.update(valid ? "setup bytes" : "invalid")
				.digest("base64"),
			cache: { current: "1", target: "2" },
		});
		try {
			await Promise.race([received.promise, transfer]);
			expect(fs.readFileSync(`${setup()}.version`, "utf8")).toBe("2");
			expect(await prune("2")).toMatchObject({ event: "cache-prune-skipped", reason: "locked" });
		} finally {
			finish.resolve();
			if (valid) await transfer;
			else await expect(transfer).rejects.toMatchObject({ code: "update_hash" });
		}
		expect(fs.existsSync(lock())).toBe(false);
		expect(fs.existsSync(setup())).toBe(valid);
		expect(fs.existsSync(`${setup()}.partial`)).toBe(false);
	} finally {
		finish.resolve();
		await new Promise<void>(resolve => server.close(() => resolve()));
	}
});
