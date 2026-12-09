import { access, mkdtemp, readFile, rm } from "node:fs/promises";
import { createServer } from "node:http";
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
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { USAGE_HISTORY, USAGE_OVERVIEW, USAGE_REFRESH } from "../../shared/usage-overview";
import { AccountsCoreBridge } from "../accounts-bridge";
import { CoreProcess, core } from "../core/process";
import { setOmpAccountSwitchHandler } from "../local/settings";
import { nativeBinPath } from "../native-bin";
import { createOmpAccountSwitchHandler } from "../omp-account-switch";
import { SidecarManager } from "../sidecar";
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
	it("reads a paired computer's usage history from that computer only", async () => {
		const invoke = vi.fn(async () => undefined as never);
		const api = createOmpApi({ invoke, send() {}, on: () => () => {} });
		await api.accountTarget!("mini").usageHistory({ key: "acct_a", sinceMs: 1 });
		const [outer, raw] = invoke.mock.calls[0] as unknown as [string, unknown];
		expect(outer).toBe(REMOTE_ACCOUNTS);
		expect(pairedAccountRequest(raw)).toEqual({ channel: "usage:history", args: [{ key: "acct_a", sinceMs: 1 }] });
	});
	it("stores a key and updates accounts and roles only on the host across the encrypted link", async () => {
		const rig = new DevicesRig();
		const dir = await mkdtemp(join(tmpdir(), "paired-accounts-"));
		const start = () => new CoreProcess({ binary: () => nativeBinPath("momo-core"), log() {} });
		const local = start(),
			host = core();
		const bridge = new AccountsCoreBridge(join(dir, "host"));
		let lane: SidecarManager | undefined;
		const endpoint = createServer((_req, res) => {
			res.setHeader("Content-Type", "application/json");
			res.end(
				JSON.stringify({
					data: [{ id: "claude-opus-4-6", supportedEffortLevels: ["low", "high"], supportsFastMode: true }],
				}),
			);
		});
		try {
			await new Promise<void>(resolve => endpoint.listen(0, "127.0.0.1", resolve));
			const address = endpoint.address();
			if (!address || typeof address === "string") throw new Error("Missing test endpoint");
			const customBaseUrl = `http://127.0.0.1:${address.port}/v1`;
			for (const [name, process] of [
				["local", local],
				["host", host],
			] as const)
				await process.call("ipc.start", { userData: join(dir, name), policy: IPC_POLICY });
			const { a, b, hostId } = await rig.connected();
			b.services.call.mockImplementation(async (peer, method, raw) =>
				method === "host.accounts"
					? servePairedAccounts(peer.deviceId, raw, host)
					: method === "tab.command" && raw.rtab === "paired-tab"
						? lane?.rpcClient?.command(raw.command)
						: null,
			);
			// `remote:accounts` is the core's own (`devices/host_call.rs`): it asks the core holding device A's link to the host.
			const api = createOmpApi({
				async invoke<T>(channel: string, ...args: unknown[]) {
					const { result } = await host.call<{ value: T }>("ipc.call", {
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
				host.call("ipc.call", {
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
				customBaseUrl,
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
			const target = (
				await api.accounts.addApi({
					backend: { kind: "direct_api", provider: "anthropic" },
					label: "Second host account",
					apiKey: "test-only",
					customBaseUrl,
				})
			).account!;
			expect((await api.accounts.verify({ id: target.id, modelsOnly: true })).account?.cachedModels).toEqual([
				expect.objectContaining({ id: "claude-opus-4-6", reasoningEfforts: ["low", "high"] }),
			]);
			await bridge.connect(host);
			setOmpAccountSwitchHandler(
				createOmpAccountSwitchHandler({
					resolveAccountSelection: ref => bridge.resolveAccountSelection(ref),
					sidecarPool: () => ({
						tabInventory: () => [],
						resumeFacts: () => [],
						tabWindows: () => [],
						sidecarForTab: () => null,
						recordTabSelection: () => true,
					}),
					isHostedTabBusy: () => false,
				}),
			);
			lane = new SidecarManager({
				cwd: dir,
				backend: added.account!.backend,
				accountId: id,
				model: "gpt-5",
				fresh: true,
				omp: async () => ({ ok: false, error: "unused" }),
			});
			lane.start();
			expect(await lane.waitForSwitchSettlement()).toEqual({ ok: true });
			const send = (command: RpcCommand) =>
				a.devices.request<RpcResponse>(hostId, "tab.command", { rtab: "paired-tab", command });
			expect(
				await send({
					type: "set_model",
					provider: "anthropic",
					modelId: "claude-opus-4-6",
					accountId: target.id,
					subProvider: null,
				}),
			).toMatchObject({ success: true });
			expect(await send({ type: "get_state" })).toMatchObject({
				data: { accountId: target.id, backend: target.backend, model: { id: "claude-opus-4-6" } },
			});
			expect(await send({ type: "set_thinking_level", level: "high" })).toMatchObject({
				success: true,
				data: { thinkingLevel: "high" },
			});
			expect(await send({ type: "set_fast_mode", enabled: true })).toMatchObject({ success: true });
			expect(await send({ type: "get_state" })).toMatchObject({
				data: { fastModeEnabled: true, thinkingConfigured: "high", availableThinkingLevels: ["low", "high"] },
			});
			lane.dispose();
			expect((await api.accounts.remove({ id: target.id })).ok).toBe(true);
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
					config: {
						...saved.config,
						worker: model,
						review: model,
						fastHelper: model,
						design: model,
						roleAlternates: { design: [{ ...model, modelId: "second-model" }] },
					},
				}),
			).toMatchObject({ ok: true });
			expect((await api.orchestration.get()).config).toMatchObject({
				defaultCoordinator: model,
				worker: model,
				review: model,
				fastHelper: model,
				design: model,
				roleAlternates: { design: [{ ...model, modelId: "second-model" }] },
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
			lane?.dispose();
			bridge.dispose();
			setOmpAccountSwitchHandler(undefined);
			endpoint.closeAllConnections();
			await new Promise<void>(resolve => endpoint.close(() => resolve()));
			await rig.dispose();
			await Promise.all([local.stop(), host.stop()]);
			await rm(dir, { recursive: true, force: true });
		}
	}, 30_000);
	it("lets the core send a paired computer the same account channels as pairedAccountRequest", async () => {
		const source = await readFile(
			join(__dirname, "../../../native/momo/crates/remote/src/remote/devices/host_call.rs"),
			"utf8",
		);
		const list = /PAIRED_ACCOUNT_CHANNELS: &\[&str\] = &\[([^\]]*)\]/.exec(source)?.[1] ?? "";
		const rust = [...list.matchAll(/"([^"]+)"/g)].map(m => m[1]!);
		const allowed = [USAGE_OVERVIEW, USAGE_HISTORY, USAGE_REFRESH, ...ACCOUNT_IPC_CHANNELS].filter(channel => {
			try {
				pairedAccountRequest({ channel, args: [] });
				return true;
			} catch {
				return false;
			}
		});
		expect(rust.sort()).toEqual(allowed.sort());
	});
	it("refuses non-account operations and attempts to redirect a stored secret", () => {
		for (const channel of ["accounts.resolveSession", "tabs:set-selection", "shell:open-external", ACCOUNTS_UPDATE])
			expect(() => pairedAccountRequest({ channel, args: [{ customBaseUrl: "https://example.test" }] })).toThrow();
	});
});
