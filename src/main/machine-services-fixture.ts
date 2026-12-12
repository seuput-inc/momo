/** Runner integration tests use the same profile gate and machine setup lookup as a desktop launch.
 * Open setup without starting its installer or scheduling updates. */
import { mkdtempSync, rmSync } from "node:fs";
import { writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ToolsClient } from "./tools/client";

export async function runnerProfile(bin: () => string | Promise<string> | null, enabled = true) {
	const userData = mkdtempSync(join(tmpdir(), "momo-runner-profile-"));
	const client = new ToolsClient({
		opts: {
			platform: process.platform === "win32" ? "win32" : "darwin",
			arch: process.arch,
			userData,
			toolsDir: userData,
			bunInstall: userData,
			appVersion: "0.0.0",
			testedOmp: "19.2.0",
			automatic: false,
			scheduled: { omp: false, cli: false, ext: false },
		},
		asks: {
			ompResolution: async () => {
				const file = await bin();
				if (!file) return { ok: false, error: "omp missing" };
				return { ok: true, runtime: { bin: file, version: "19.2.0" } };
			},
			ompReady: () => {},
			firstTab: async () => {},
			releaseHelpers: async () => {},
			resume: async () => {},
			applyExtensionUpdate: () => {},
			notify: () => {},
			stock: async () => null,
			workspaceDirs: () => [],
		},
		onState: () => {},
	});
	const close = () => {
		client.close();
		rmSync(userData, { recursive: true, force: true });
	};
	try {
		await writeFile(join(userData, "prefs.json"), JSON.stringify({ proxyUrl: "http://fixture.invalid:3210" }));
		// Register an isolated account without subscribing to the background catalog probe,
		// which would run the computer's installed omp instead of the test launcher.
		const account = {
			id: "acc_fixture",
			kind: "omp",
			backend: { kind: "omp" },
			label: "Fixture",
			enabled,
			storageSpec: { kind: "omp_profile", isolated: true, relative_dir: "omp/acc_fixture" },
			status: { state: "needs_auth" },
			createdAtMs: 1,
			updatedAtMs: 1,
		};
		await writeFile(
			join(userData, "accounts.json"),
			JSON.stringify({ version: 2, revision: 1, accounts: [account] }),
		);
		client.state();
		return close;
	} catch (error) {
		close();
		throw error;
	}
}
