/** The native session commands use this spawn's stock and bridge handles. Stock owns the session mutations. */
import { resolve } from "node:path";
import type { MessagesPage } from "../../shared/rpc-types";
import { CorePort } from "../core/ports";
import { CoreError, core } from "../core/process";
import { handlers as extraHandlers } from "./session-extras";
import { renameStoredSession } from "./session-files";
import { type LocalCommandContext, LocalCommandError, type LocalHandler } from "./types";

type Command = Parameters<LocalHandler>[0];
interface TranscriptCache {
	version: string;
	keys: string[];
}
export interface TranscriptReply {
	data?: MessagesPage | Pick<MessagesPage, "messages">;
	cacheKey?: string;
}
export interface TranscriptRead {
	command: Command;
	cached?: TranscriptCache;
}
export interface TranscriptRelay {
	readTranscript(read: TranscriptRead): Promise<TranscriptReply>;
}

// Keep JS object identity for readers of the same tail. Only the native pager issues and selects keys.
const tails = new WeakMap<object, { version: string; pages: Map<string, MessagesPage> }>();

async function command(cmd: Command, ctx: LocalCommandContext, cached?: TranscriptCache) {
	let hostResult: unknown;
	const port = new CorePort({
		stock: async (next: Command) => {
			hostResult = await ctx.send(next);
		},
		streaming: async () => (await ctx.send<{ isStreaming: boolean }>({ type: "get_state" })).isStreaming === true,
		transcript: (params: unknown) => ctx.bridge.request("sessions.transcript", params),
		paths: (target: string) => [resolve(target), ctx.sessionFile === undefined ? null : resolve(ctx.sessionFile)],
		bridge: async ({ method, params }: { method: string; params: unknown }) => {
			hostResult = await ctx.bridge.request(method, params ?? undefined);
		},
		rename: ({ target, name }: { target: string; name: string }) => renameStoredSession(ctx.omp, target, name),
	});
	try {
		const { result } = await core().call<TranscriptReply & { hostResult?: boolean }>(
			"sessions.command",
			{
				command: cmd,
				port: port.id,
				cached,
			},
			{ timeoutMs: 2 ** 31 - 1 },
		);
		return { wire: result, value: result.hostResult ? hostResult : undefined };
	} catch (error) {
		if (!(error instanceof CoreError)) throw error;
		if (error.code === "session_command" || error.code === "bridge_error" || error.code === "port_error")
			throw new Error(error.message);
		throw new LocalCommandError(error.message, error.code);
	} finally {
		port.close();
	}
}

const transcript: LocalHandler = async (cmd, ctx) => {
	const held = tails.get(ctx.bridge);
	const cached = held && { version: held.version, keys: [...held.pages.keys()] };
	const relay: LocalCommandContext["bridge"] & Partial<TranscriptRelay> = ctx.bridge;
	const { data, cacheKey } = relay.readTranscript
		? await relay.readTranscript({ command: cmd, cached })
		: (await command(cmd, ctx, cached)).wire;
	if (!data && cacheKey !== undefined) return held?.pages.get(cacheKey);
	if (cacheKey !== undefined && data && "totalMessages" in data && data.version !== undefined) {
		const last = tails.get(ctx.bridge);
		if (last?.version === data.version) last.pages.set(cacheKey, data);
		else tails.set(ctx.bridge, { version: data.version, pages: new Map([[cacheKey, data]]) });
	}
	return data;
};

const session: LocalHandler = async (cmd, ctx) => (await command(cmd, ctx)).value;

export const handlers: Record<string, LocalHandler> = {
	...extraHandlers,
	get_transcript: transcript,
	get_transcript_page: transcript,
	switch_session: session,
	set_session_name: session,
	set_session_pinned: session,
	set_entry_label: session,
	get_session_tree: session,
	switch_leaf: session,
	fork_from: session,
};
