/**
 * Session-bound commands use the gui-bridge. For plugin doctor and the update check, the core
 * runs the resolved stock CLI. `ompUpdateEnv` points stock at this install and its registry.
 * Installing stays with the computer's OmpUpdater, including on a paired host.
 */
import type { RpcOmpUpdateResult, RpcPluginDoctorResult, RpcWebPeek } from "../../shared/rpc-types";
import { clearAgentWorktrees, listAgentWorktrees, type OmpCliLaunch } from "../agent-worktrees";
import { CoreError, core } from "../core/process";
import { ompRunEnv, ompUpdateEnv } from "../omp-runtime";
import { spawnPath } from "../shell-env";
import { TranscriptionError, transcriptionTargets } from "../transcription-target";
import { type LocalCommandContext, LocalCommandError, type LocalHandler } from "./types";

export function ompLaunch(
	{ omp }: Pick<LocalCommandContext, "omp">,
	action: string,
	env?: Record<string, string>,
): OmpCliLaunch {
	if (omp.basePath === undefined) throw new Error(`No resolved omp launcher for ${action}`);
	return { bin: omp.bin, env: ompRunEnv(omp.bin, omp.basePath, env) };
}

export async function ompFact(
	method: "omp.pluginDoctor" | "omp.checkUpdate",
	ctx: Pick<LocalCommandContext, "omp" | "cwd">,
) {
	const env = method === "omp.checkUpdate" ? ompUpdateEnv(ctx.omp.bin, await spawnPath()) : undefined;
	const launch = ompLaunch(ctx, method, env);
	try {
		// Stock has 60 seconds. Leave the core time to return its own timeout.
		const { result } = await core().call<RpcOmpUpdateResult | RpcPluginDoctorResult>(
			method,
			{ ...launch, cwd: ctx.cwd },
			{ timeoutMs: 70_000 },
		);
		return result;
	} catch (error) {
		if (error instanceof CoreError && (error.code === "doctor_failed" || error.code === "update_check_failed")) {
			throw new LocalCommandError(error.message, error.code);
		}
		throw error;
	}
}

/** Forward to a gui-bridge method with the command's own fields as params. */
function viaBridge(method: string): LocalHandler {
	return ({ type: _type, id: _id, ...params }, ctx) => ctx.bridge.request(method, params);
}

/**
 * A dictation command: the bridge's (stock's speech model on this computer, the default), or, while the person chose
 * an OpenAI-compatible service (`transcription-target.ts`), `external`'s answer. Nothing leaves the computer otherwise.
 */
function dictation(method: string, external: LocalHandler): LocalHandler {
	const local = viaBridge(method);
	return (command, ctx) => (transcriptionTargets()?.external() ? external(command, ctx) : local(command, ctx));
}

/** A take sent whole to the service; its failures keep their `transcription_*` code for the composer. */
const transcribeExternally: LocalHandler = async command => {
	const targets = transcriptionTargets();
	if (!targets) throw new LocalCommandError("Dictation is not available yet", "transcription_not_set_up");
	const audio = typeof command.audioBase64 === "string" ? Buffer.from(command.audioBase64, "base64") : null;
	if (!audio || audio.length === 0) throw new LocalCommandError("No audio to transcribe", "invalid_params");
	try {
		return await targets.transcribe(
			audio,
			typeof command.mimeType === "string" ? command.mimeType : "audio/wav",
			typeof command.requestId === "string" ? command.requestId : undefined,
		);
	} catch (error) {
		if (error instanceof TranscriptionError || error instanceof CoreError)
			throw new LocalCommandError(error.message, error.code);
		throw error;
	}
};

export const handlers: Record<string, LocalHandler> = {
	project_ask_form: viaBridge("project_ask_form"),
	transcribe_audio: dictation("transcribe_audio", transcribeExternally),
	// A take's cancel: the service's request ends at once. Stock's own transcription has no cancel; the page drops its
	// late words either way.
	transcribe_cancel: async command => {
		const id = typeof command.requestId === "string" ? command.requestId : "";
		return transcriptionTargets()?.cancel(id) ?? { cancelled: false };
	},
	synthesize_speech: viaBridge("synthesize_speech"),
	// The service needs no model here: nothing to download or warm, and no live take (the take goes whole).
	stt_prepare: dictation("stt_prepare", async () => ({
		language: null,
		modelKey: "openai-compatible",
		state: "ready",
	})),
	stt_warm: dictation("stt_warm", async () => ({ warmed: false })),
	stt_stream_start: dictation("stt_stream_start", async () => ({ streamId: null })),
	stt_stream_audio: viaBridge("stt_stream_audio"),
	stt_stream_stop: viaBridge("stt_stream_stop"),
	stt_stream_cancel: viaBridge("stt_stream_cancel"),
	dictation_cleanup: viaBridge("dictation_cleanup"),
	debug: viaBridge("debug"),
	// Preview panel agent browsing: stock's browser relay inside this tab's omp (gui-bridge browser-relay.ts).
	browser_relay_start: viaBridge("browser.relay_start"),
	browser_relay_stop: viaBridge("browser.relay_stop"),
	get_security_dashboard: viaBridge("security_dashboard"),
	get_security_scan: viaBridge("security_scan"),
	security_start: viaBridge("security_start"),
	security_cancel: viaBridge("security_cancel"),
	security_set_disposition: viaBridge("security_set_disposition"),
	security_validate: async (command, ctx) => {
		const { prompt } = await ctx.bridge.request<{ prompt: string }>("security_validation_prompt", {
			scanId: command.scanId,
			findingId: command.findingId,
		});
		// A normal user turn; while the agent streams it queues as a follow-up (fork parity).
		await ctx.send({ type: "prompt", message: prompt, streamingBehavior: "followUp" });
		return { accepted: true };
	},
	get_ssh_hosts: viaBridge("ssh_hosts"),
	ssh_manage: viaBridge("ssh_manage"),
	ssh_test: viaBridge("ssh_test"),
	get_omp_update: (_command, ctx) => ompFact("omp.checkUpdate", ctx),
	get_plugin_doctor: (_command, ctx) => ompFact("omp.pluginDoctor", ctx),
	// Agent-managed worktrees under ~/.omp/wt (stock `omp worktree list|clear --json`, orphaned only).
	get_agent_worktrees: (_command, ctx) => listAgentWorktrees(ompLaunch(ctx, "worktrees"), ctx.cwd),
	clear_agent_worktrees: (_command, ctx) => clearAgentWorktrees(ompLaunch(ctx, "worktrees"), ctx.cwd),
	// A conversation link's hover card: the core reads the page (crates/core/src/web_peek.rs) on this tab's computer.
	web_peek: async command =>
		(await core().call<RpcWebPeek | null>("webPeek.get", { url: String(command.url) }, { timeoutMs: 10_000 })).result,
};
