/**
 * The dev harness's provider CLIs (Settings › Updates & about › CLI tools, `shared/cli-tools.ts`): Claude Code as the
 * person's own copy, Codex CLI with a newer version waiting, Antigravity CLI missing. Install and Update now play the
 * core's pushes (bytes arriving, then up to date) on `cli-tools:state`. A paired computer (a device id after the CLI)
 * answers its own list: everything Momo's, Antigravity CLI with a newer version waiting. omp's line in the same list
 * (`shared/omp-update.ts`): this computer's is current, the paired computer's has a newer omp held back; Update now
 * plays the updater's pushes (checking, updating, then current) on `omp-update:state` / `host-omp-update:state`.
 */
import type { CliToolKind, CliToolStatus, CliToolsState } from "../../shared/cli-tools";
import { IPC_COMMANDS, IPC_EVENTS } from "../../shared/ipc-types";
import tested from "../../shared/omp-tested.json";
import type { OmpUpdateState } from "../../shared/omp-update";
import type { RpcOmpUpdateResult } from "../../shared/rpc-types";
import { isNewer } from "../../shared/version";

const MB = 1024 * 1024;

function row(cli: CliToolKind, binary: string, patch: Partial<CliToolStatus>): CliToolStatus {
	return {
		cli,
		binary,
		phase: "up_to_date",
		installed: true,
		version: null,
		latest: null,
		source: "managed",
		message: null,
		error: null,
		received: null,
		total: null,
		activeSessions: 0,
		checkedAt: Date.now(),
		installable: true,
		downloadPage: "https://example.invalid/download",
		...patch,
	};
}

export function createCliToolsFixture(emit: (channel: string, payload: unknown) => void) {
	const state: CliToolsState = {
		autoUpdate: true,
		tools: [
			row("claude_code", "claude", { version: "2.1.335", latest: "2.1.335", source: "system" }),
			row("codex", "codex", { phase: "update_available", version: "0.172.0", latest: "0.173.0" }),
			row("antigravity", "agy", { phase: "missing", installed: false, source: null }),
		],
	};
	const remote: CliToolsState = {
		autoUpdate: true,
		tools: [
			row("claude_code", "claude", { version: "2.1.335", latest: "2.1.335" }),
			row("codex", "codex", { version: "0.173.0", latest: "0.173.0" }),
			row("antigravity", "agy", { phase: "update_available", version: "1.5.20", latest: "1.5.23" }),
		],
	};
	const snapshot = (): CliToolsState => structuredClone(state);
	/** Bytes arrive for a few seconds (a capture catches the bar half full), then the CLI is current. */
	const play = (target: CliToolsState, cli: CliToolKind, phase: "installing" | "updating", version: string) => {
		const tool = target.tools.find(tool => tool.cli === cli);
		if (!tool) return;
		const patch = (next: Partial<CliToolStatus>) => {
			Object.assign(tool, next);
			if (target === state) emit(IPC_EVENTS.CLI_TOOLS_STATE, snapshot());
		};
		const total = 64 * MB;
		patch({ phase, received: 0, total, error: null });
		let step = 0;
		const timer = setInterval(() => {
			step += 1;
			if (step < 8) {
				patch({ received: Math.min(total, Math.round((total * step) / 8)) });
				return;
			}
			clearInterval(timer);
			patch({
				phase: "up_to_date",
				installed: true,
				version,
				latest: version,
				source: tool.source ?? "managed",
				received: null,
				total: null,
				checkedAt: Date.now(),
			});
		}, 1000);
	};
	const NEWER_OMP = "19.4.1";
	const omp = (patch: Partial<OmpUpdateState>): OmpUpdateState => ({
		enabled: true,
		scheduled: true,
		phase: "idle",
		installed: tested.version,
		latest: tested.version,
		checkedAt: Date.now(),
		updatedTo: null,
		failure: null,
		tested: tested.version,
		held: null,
		...patch,
	});
	let localOmp = omp({});
	let remoteOmp = omp({ latest: NEWER_OMP, held: { version: NEWER_OMP, reason: "untested" } });
	/** A manual pass: a check, the install of the newest omp, then idle on it. */
	const playOmp = (read: () => OmpUpdateState, write: (next: OmpUpdateState) => void) => {
		const target = read().latest ?? read().installed;
		write({ ...read(), phase: "checking", failure: null });
		setTimeout(() => write({ ...read(), phase: "updating" }), 1500);
		setTimeout(
			() => write({ ...read(), phase: "idle", installed: target, latest: target, updatedTo: target, held: null }),
			4500,
		);
	};
	const ompAnswer = (channel: string, args: unknown[]): { value: unknown } | undefined => {
		const writeLocal = (next: OmpUpdateState) => {
			localOmp = next;
			emit(IPC_EVENTS.OMP_UPDATE_STATE, structuredClone(localOmp));
		};
		const writeRemote = (next: OmpUpdateState) => {
			remoteOmp = next;
			emit(IPC_EVENTS.HOST_OMP_UPDATE_STATE, { device: args[0], state: structuredClone(remoteOmp) });
		};
		switch (channel) {
			case IPC_COMMANDS.OMP_UPDATE_GET_STATE:
				return { value: structuredClone(localOmp) };
			case IPC_COMMANDS.OMP_UPDATE_NOW:
				if (localOmp.phase === "idle") playOmp(() => localOmp, writeLocal);
				return { value: undefined };
			case IPC_COMMANDS.HOST_OMP_UPDATE_GET:
				return { value: structuredClone(remoteOmp) };
			case IPC_COMMANDS.HOST_OMP_UPDATE_NOW:
				if (remoteOmp.phase === "idle") playOmp(() => remoteOmp, writeRemote);
				return { value: structuredClone(remoteOmp) };
			default:
				return undefined;
		}
	};
	return {
		setAutoUpdate(enabled: boolean, device?: string) {
			if (device) {
				remote.autoUpdate = enabled;
				remoteOmp.enabled = enabled;
				emit(IPC_EVENTS.HOST_OMP_UPDATE_STATE, { device, state: structuredClone(remoteOmp) });
			} else {
				state.autoUpdate = enabled;
				localOmp.enabled = enabled;
				emit(IPC_EVENTS.CLI_TOOLS_STATE, snapshot());
				emit(IPC_EVENTS.OMP_UPDATE_STATE, structuredClone(localOmp));
			}
		},
		ompCheck(device?: string): RpcOmpUpdateResult {
			const { installed, latest } = device ? remoteOmp : localOmp;
			return {
				currentVersion: installed ?? "",
				latestVersion: latest ?? "",
				updateAvailable: !!latest && isNewer(latest, installed),
				checkedAt: new Date().toISOString(),
				distribution: "system",
				installStrategy: "omp-update",
			};
		},
		answer(channel: string, args: unknown[]): { value: unknown } | undefined {
			const ompValue = ompAnswer(channel, args);
			if (ompValue) return ompValue;
			const cli = args[0] as CliToolKind | undefined;
			const device = channel === IPC_COMMANDS.CLI_TOOLS_GET_STATE ? args[0] : args[1];
			const target = typeof device === "string" && device ? remote : state;
			switch (channel) {
				case IPC_COMMANDS.CLI_TOOLS_INSTALL:
					if (cli) play(target, cli, "installing", "1.5.23");
					return { value: structuredClone(target) };
				case IPC_COMMANDS.CLI_TOOLS_UPDATE:
					if (cli) play(target, cli, "updating", target.tools.find(tool => tool.cli === cli)?.latest ?? "");
					return { value: structuredClone(target) };
				case IPC_COMMANDS.CLI_TOOLS_CHECK:
				case IPC_COMMANDS.CLI_TOOLS_GET_STATE:
					return { value: structuredClone(target) };
				default:
					return undefined;
			}
		},
	};
}
