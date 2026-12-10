/**
 * Stock builtin slash commands driven headlessly through `prompt`.
 *
 * Stock omp runs a builtin (`/fresh`, `/add-dir`, `/shake`, …) inside the
 * `prompt` handler and acks with `agentInvoked: false`; its text reply rides
 * `command_output` frames straight to the renderer. A name stock does not know
 * as a builtin would instead reach the model as a user prompt, so every call
 * first has the core check the name against the spawn's advertised commands
 * (`tabCommands.slash`, `crates/agentctl/src/sidecar/tab_commands.rs`).
 */
import { CoreError, core } from "../core/process";
import { type BridgeClient, type LocalCommandContext, LocalCommandError } from "./types";

/** The commands each omp spawn advertises (keyed by its bridge client, which lives exactly as long). */
const spawnCommands = new WeakMap<BridgeClient, Promise<unknown>>();

function loadCommands(ctx: LocalCommandContext): Promise<unknown> {
	const cached = spawnCommands.get(ctx.bridge);
	if (cached) return cached;
	const loading = ctx
		.send<{ commands?: unknown }>({ type: "get_available_commands" })
		.then(data => data?.commands ?? []);
	spawnCommands.set(ctx.bridge, loading);
	// A failed lookup must not poison the cache for the rest of the spawn.
	loading.catch(() => spawnCommands.delete(ctx.bridge));
	return loading;
}

/**
 * Run `line` (e.g. `/add-dir /tmp`) as a stock builtin. Resolves with whether the
 * builtin started an agent turn; rejects with code `unsupported` when this omp
 * has no such builtin.
 */
export async function runSlashCommand(ctx: LocalCommandContext, line: string): Promise<{ agentInvoked: boolean }> {
	const commands = await loadCommands(ctx);
	const { result } = await core()
		.call<{ message: string }>("tabCommands.slash", { line, commands, version: ctx.omp.version })
		.catch((error: unknown) => {
			if (error instanceof CoreError && error.code === "unsupported")
				throw new LocalCommandError(error.message, error.code);
			throw error;
		});
	const data = await ctx.send<{ agentInvoked?: boolean } | undefined>({ type: "prompt", message: result.message });
	return { agentInvoked: data?.agentInvoked === true };
}
