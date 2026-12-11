import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SetupState } from "../shared/setup";
import { core, stopCore } from "./core/process";
import {
	followSetupState,
	OmpUnavailableError,
	type OmpUsableNow,
	ompAvailability,
	resetOmpAvailability,
} from "./omp-availability";
import * as ompRuntime from "./omp-runtime";
import { SessionIndex } from "./session-index";
import { configureStockHelper, stockHelperHost, stockHelperRequest, stopStockHelper } from "./stock-helper";
import { ToolsClient } from "./tools/client";

let dir: string;
let client: ToolsClient;
let installed: boolean;
let launcher: string;
let edges: OmpUsableNow[];

beforeEach(async () => {
	dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-availability-"));
	launcher = path.join(dir, "bin", "omp");
	await fs.mkdir(path.dirname(launcher));
	await fs.writeFile(launcher, "");
	await fs.writeFile(
		path.join(dir, "package.json"),
		JSON.stringify({ name: "@oh-my-pi/pi-coding-agent", version: "19.2.0" }),
	);
	await fs.mkdir(path.join(dir, "stock-helper"));
	await fs.writeFile(
		path.join(dir, "stock-helper", "host.ts"),
		`
require("node:readline").createInterface({input: process.stdin}).on("line", line => {
    const { id } = JSON.parse(line);
    console.log(JSON.stringify({id, result: {root: process.env.OMP_PACKAGE_ROOT, socket: process.env.MOMO_SOCKET, test: process.env.MOMO_TEST_PRIVATE, notifications: process.env.PI_NOTIFICATIONS}}));
});
`,
	);
	installed = false;
	edges = [];
	client = new ToolsClient({
		opts: {
			platform: "darwin",
			arch: "arm64",
			userData: dir,
			toolsDir: dir,
			bunInstall: dir,
			appVersion: "0.0.0",
			testedOmp: "19.2.0",
			automatic: false,
			scheduled: { omp: false, cli: false, ext: false },
		},
		asks: {
			ompResolution: async () =>
				installed
					? { ok: true, runtime: { bin: launcher } }
					: { ok: false, error: "omp not found", reason: { kind: "not-found" } },
			ompReady: () => {},
			firstTab: async () => {},
			releaseHelpers: async () => {},
			resume: async () => {},
			applyExtensionUpdate: () => {},
			notify: () => {},
			stock: async () => null,
			workspaceDirs: () => [],
		},
		onState: (part, state) => {
			if (part !== "setup") return;
			const edge = followSetupState(state as SetupState);
			if (edge) edges.push(edge);
		},
	});
	configureStockHelper(dir);
	client.state();
});

afterEach(async () => {
	client.close();
	await stopStockHelper();
	configureStockHelper(path.resolve("resources/gui-bridge"));
	resetOmpAvailability();
	vi.restoreAllMocks();
	vi.unstubAllEnvs();
	await fs.rm(dir, { recursive: true, force: true });
});

// With automatic installs off this operation repeats machine setup's detection only.
const detect = () => client.installForConnection("gh");

describe("machine setup and the desktop stock host", () => {
	it("reports an ordinary launch once and starts the detected package without a Node launch callback", async () => {
		expect(followSetupState(client.state().setup)).toBeNull();
		expect(ompAvailability()).toBe("unknown");
		installed = true;
		await detect();
		expect(edges).toEqual([{ refused: false }]);
		expect(ompAvailability()).toBe("usable");
		vi.stubEnv("MOMO_SOCKET", "old-socket");
		vi.stubEnv("MOMO_TEST_PRIVATE", "test");
		const resolve = vi.spyOn(ompRuntime, "installedOmpForProfile");
		const worker = await stockHelperRequest<{ root: string; notifications: string }>("fixture.env");
		expect(worker).toEqual({ root: await fs.realpath(dir), notifications: "off" });
		expect(resolve).not.toHaveBeenCalled();
		await detect();
		expect(edges).toEqual([{ refused: false }]);
	}, 60000);

	it("uses the newly detected package when the first stock probe reports missing late", async () => {
		const probe = Promise.withResolvers<Awaited<ReturnType<typeof ompRuntime.installedOmpForProfile>>>();
		const resolve = vi.spyOn(ompRuntime, "installedOmpForProfile").mockReturnValue(probe.promise);
		const pending = stockHelperRequest("fixture.env");
		await vi.waitFor(() => expect(resolve).toHaveBeenCalledOnce());
		installed = true;
		await detect();
		probe.resolve({ ok: false, error: "omp was missing" });
		await expect(pending).resolves.toMatchObject({ notifications: "off" });
		expect(edges).toEqual([{ refused: false }]);
	}, 60000);

	it("refuses direct core requests while missing, lists no sessions and wakes refused readers on install", async () => {
		const resolve = vi.spyOn(ompRuntime, "installedOmpForProfile");
		await detect();
		expect(ompAvailability()).toBe("missing");
		expect(edges).toEqual([]);
		await expect(
			core().call("stock.request", { host: stockHelperHost(), method: "sessions.list", timeoutMs: 1000 }),
		).rejects.toMatchObject({ code: "omp_unavailable" });
		await expect(stockHelperRequest("sessions.list")).rejects.toBeInstanceOf(OmpUnavailableError);
		const index = new SessionIndex(dir, dir, null, dir);
		try {
			await expect(index.list("global")).resolves.toEqual([]);
		} finally {
			index.stop();
		}
		expect(resolve).not.toHaveBeenCalled();
		installed = true;
		await detect();
		expect(edges).toEqual([{ refused: true }]);
	}, 60000);

	it.each([false, true])(
		"remembers a refused read before detection (core replaced: %s)",
		async replaced => {
			vi.stubEnv("MOMO_OMP", path.join(dir, "missing-omp"));
			const index = new SessionIndex(dir, dir, null, dir);
			try {
				await expect(index.list("global")).resolves.toEqual([]);
				if (replaced) {
					client.close();
					await stopCore();
					client.state();
				}
				installed = true;
				await detect();
				expect(edges).toEqual([{ refused: true }]);
			} finally {
				index.stop();
			}
		},
		60000,
	);
});
