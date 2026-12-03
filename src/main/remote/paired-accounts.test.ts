import { access, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import {
	ACCOUNT_IPC_CHANNELS,
	ACCOUNTS_UPDATE,
	pairedAccountRequest,
	REMOTE_ACCOUNTS,
} from "../../shared/account-channels";
import { createOmpApi } from "../../shared/omp-api";

import { CorePort } from "../core/ports";
import { CoreProcess } from "../core/process";
import { nativeBinPath } from "../native-bin";
import { IPC_POLICY } from "../web/ipc-policy";
import { servePairedAccounts } from "./host-services";
import { DevicesRig } from "./test-devices";

describe("paired account settings", () => {
	it("sends every operation solely to the selected device and keeps local requests on their original channels", async () => {
		const invoke = vi.fn(async () => undefined as never);
		const api = createOmpApi({ invoke, send() {}, on: () => () => {} });
		const target = api.accountTarget!("mini");
		for (const methods of [target.accounts, target.orchestration]) {
			for (const [key, method] of Object.entries(methods)) {
				if (key !== "onChanged") await method({});
			}
		}
		const channels = invoke.mock.calls.map(call => {
			const [outer, raw] = call as unknown as [string, { device: string }];
			expect([outer, raw.device]).toEqual([REMOTE_ACCOUNTS, "mini"]);
			return pairedAccountRequest(raw).channel;
		});
		expect(channels.sort()).toEqual(ACCOUNT_IPC_CHANNELS.filter(c => c !== "tabs:set-selection").sort());
		await api.accounts.list();
		expect(invoke).toHaveBeenLastCalledWith("accounts:list");
	});
	it("stores a key and updates accounts and roles only on the host across the encrypted link", async () => {
		const rig = new DevicesRig();
		const dir = await mkdtemp(join(tmpdir(), "paired-accounts-"));
		const start = () => new CoreProcess({ binary: () => nativeBinPath("momo-core"), log() {} });
		const local = start(),
			host = start();
		let port: CorePort | undefined;
		try {
			for (const [name, process] of [
				["local", local],
				["host", host],
			] as const)
				await process.call("ipc.start", { userData: join(dir, name), policy: IPC_POLICY });
			const { a, b, hostId } = await rig.connected();
			b.services.call.mockImplementation(async (peer, method, raw) =>
				method === "host.accounts" ? servePairedAccounts(peer.deviceId, raw, host) : null,
			);
			port = new CorePort(
				{ accounts: (call: { arg: unknown }) => a.devices.pairedAccounts(call.arg) },
				undefined,
				local,
			);
			await local.call("remote.ipcPort", { port: port.id });
			const api = createOmpApi({
				async invoke<T>(channel: string, ...args: unknown[]) {
					const { result } = await local.call<{ value: T }>("ipc.call", {
						caller: { key: "w1", window: 1 },
						channel,
						dir: "invoke",
						args,
					});
					return result.value;
				},
				send() {},
				on: () => () => {},
			}).accountTarget!(hostId);
			await expect(
				local.call("ipc.call", {
					caller: { key: "c1", connId: "1", deviceId: "phone" },
					channel: REMOTE_ACCOUNTS,
					dir: "invoke",
					args: [{ device: hostId, channel: "accounts:list", args: [] }],
				}),
			).rejects.toThrow(/Desktop window required/);
			const added = await api.accounts.addApi({
				backend: { kind: "direct_api", provider: "open_ai" },
				label: "Remote",
				apiKey: "fake-vault-canary",
			});
			expect(added.ok).toBe(true);
			const id = added.account!.id;
			expect((await api.accounts.list()).accounts.map(a => a.id)).toEqual([id]);
			expect((await api.usageOverview()).accountCount).toBe(1);
			const localList = await local.call<{ value: { accounts: unknown[] } }>("ipc.call", {
				caller: { key: "w1" },
				channel: "accounts:list",
				dir: "invoke",
				args: [],
			});
			expect(localList.result.value.accounts).toEqual([]);
			await expect(access(join(dir, "local", "accounts", ".vault", `${id}.enc`))).rejects.toMatchObject({
				code: "ENOENT",
			});
			expect((await api.accounts.verify({ id })).ok).toBe(true);
			expect(await readFile(join(dir, "host", "accounts", ".vault", `${id}.enc`), "utf8")).not.toContain(
				"fake-vault-canary",
			);
			expect((await api.accounts.update({ id, apiKey: "replacement-canary" })).account?.id).toBe(id);
			const orch = await api.orchestration.get();
			const model = { accountId: id, modelId: "fixture-model" };
			const config = {
				...orch.config,
				defaultCoordinator: model,
				fallback: { ...orch.config.fallback, enabled: !orch.config.fallback.enabled },
			};
			expect((await api.orchestration.update({ config, expectedRevision: orch.revision })).ok).toBe(true);
			const saved = await api.orchestration.get();
			expect(saved.config.fallback.enabled).toBe(config.fallback.enabled);
			expect(
				await api.orchestration.update({
					expectedRevision: saved.revision,
					config: { ...saved.config, worker: model, review: model, fastHelper: model },
				}),
			).toMatchObject({ ok: true });
			expect((await api.orchestration.get()).config).toMatchObject({
				defaultCoordinator: model,
				worker: model,
				review: model,
				fastHelper: model,
			});
			const localRoles = await local.call<{ value: typeof orch }>("ipc.call", {
				caller: { key: "w1" },
				channel: "orchestration:get",
				dir: "invoke",
				args: [],
			});
			expect(localRoles.result.value.config.worker).toBeUndefined();
			expect(localRoles.result.value.config.fallback.enabled).toBe(orch.config.fallback.enabled);
			expect((await api.accounts.update({ id, enabled: false })).account?.enabled).toBe(false);
			for (const mode of ["isolated", "existing_host"] as const) {
				const row = (await api.accounts.addOmp({ mode, label: "OMP" })).account!;
				expect(row.storage).toMatchObject({ kind: "omp_profile", isolated: mode === "isolated" });
				expect((await api.accounts.remove({ id: row.id })).ok).toBe(true);
			}
			expect((await api.accounts.remove({ id })).ok).toBe(true);
			expect((await api.accounts.list()).accounts).toEqual([]);
		} finally {
			port?.close();
			await rig.dispose();
			await Promise.all([local.stop(), host.stop()]);
			await rm(dir, { recursive: true, force: true });
		}
	}, 30_000);
	it("refuses non-account operations and attempts to redirect a stored secret", () => {
		for (const channel of ["accounts.resolveSession", "tabs:set-selection", "shell:open-external", ACCOUNTS_UPDATE])
			expect(() => pairedAccountRequest({ channel, args: [{ customBaseUrl: "https://example.test" }] })).toThrow();
	});
});
