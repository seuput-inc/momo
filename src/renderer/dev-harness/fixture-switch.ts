/**
 * `?switch=N` (e2e/session-switch-performance.e2e.ts): N more open sessions with long working transcripts, and saved
 * ones a click opens, behind a host as slow as a real one: `&rtt=` ms per call (a paired computer), `&open=` ms to
 * resolve a saved session, `&tail=` ms to read its stored end, `&boot=` ms until its agent is ready. Every answer is a fresh parse, as the wire's is.
 */
import { IPC_COMMANDS, IPC_EVENTS, type IpcSpawnTabResult, type IpcTabInfo } from "../../shared/ipc-types";
import type { OmpTransport } from "../../shared/omp-api";
import type { RpcCommand } from "../../shared/rpc-types";
import { PROJECT, sessionPath } from "./fixture";

const query = typeof location !== "undefined" ? new URLSearchParams(location.search) : new URLSearchParams();
const number = (name: string, or: number) => Number(query.get(name) ?? or) || 0;
export const SWITCH_TABS = number("switch", 0);
const RTT = number("rtt", 0);
const OPEN = number("open", 0);
const BOOT = number("boot", 0);
const TAIL = number("tail", 0);
const TURNS = number("turns", 50);
const START = Date.parse("2026-10-17T05:00:00Z");

const PROSE =
	"The row waits for its **data** before the assertion reads it, so `findRow` settles once and the suite passes ten times in a row. ";
const CODE = Array.from({ length: 24 }, (_, i) => `const row${i} = await find(${i}, { timeout: ${i * 10} });`).join(
	"\n",
);

/** Four rows a turn (prompt, call, result, reply): the shape a working session's tail page has. */
function transcript(id: string): Record<string, unknown>[] {
	return Array.from({ length: TURNS }, (_, turn) => {
		const at = START + turn * 60_000;
		const call = `${id}-call-${turn}`;
		const rows = [
			{ role: "user", content: [{ type: "text", text: `${id} turn ${turn}: ${PROSE}` }] },
			{
				role: "assistant",
				content: [
					{ type: "text", text: PROSE.repeat(2) },
					{ type: "toolCall", id: call, name: "bash", arguments: { command: `rg -n find ${turn}` } },
				],
				stopReason: "toolUse",
			},
			{
				role: "toolResult",
				toolCallId: call,
				toolName: "bash",
				content: [{ type: "text", text: `src/lib/wait-for.ts:${turn}: find(row)\n`.repeat(40) }],
				isError: false,
			},
			{
				role: "assistant",
				content: [
					{
						type: "text",
						text: `${id} answer ${turn}\n\n${PROSE.repeat(3)}\n\n\`\`\`ts\n${CODE}\n\`\`\`\n\n- one\n- two`,
					},
				],
				stopReason: "stop",
			},
		];
		return rows.map((row, i) => ({ ...row, entryId: `${id}-${turn}-${i}`, timestamp: at + i * 1000 }));
	}).flat();
}

const idOf = (path: string) => path.split("/").at(-1)?.replace(".jsonl", "") ?? path;

const wait = (ms: number) => (ms > 0 ? new Promise<void>(resolve => setTimeout(resolve, ms)) : Promise.resolve());

export function withSwitchLoad(transport: OmpTransport, emit: (channel: string, data: unknown) => void): OmpTransport {
	if (SWITCH_TABS === 0) return transport;
	const tabs = new Map<string, IpcTabInfo>();
	const pages = new Map<string, string>();
	const add = (tabId: string, sessionId: string, path: string, status: IpcTabInfo["status"]) => {
		const info: IpcTabInfo = {
			tabId,
			cwd: PROJECT,
			status,
			active: false,
			visible: false,
			kind: "agent",
			sessionId,
			sessionPath: path,
			title: `Session ${sessionId}`,
		};
		tabs.set(tabId, info);
		return info;
	};
	for (let i = 0; i < SWITCH_TABS; i++) {
		const id = `switch-${i}`;
		const info = add(id, id, sessionPath({ sessionId: id, cwd: PROJECT }), "ready");
		// A round trip means the tab lives on another computer.
		if (RTT > 0) info.device = "switch-host";
	}
	const page = (sessionId: string) => {
		const text = pages.get(sessionId) ?? JSON.stringify(transcript(sessionId));
		pages.set(sessionId, text);
		return text;
	};
	const rpc = async (tab: IpcTabInfo, command: RpcCommand) => {
		await wait(RTT);
		const answer = (data: unknown) => ({ type: "response", command: command.type, success: true, data });
		if (tab.status === "starting")
			return {
				type: "response",
				command: command.type,
				success: false,
				code: "sidecar_not_ready",
				error: "Starting",
			};
		if (command.type === "get_transcript_page") {
			const version = `v:${tab.sessionId}`;
			const messages = page(tab.sessionId ?? "");
			if (command.ifVersion === version) return answer({ messages: [], version, unchanged: true });
			const parsed = JSON.parse(messages);
			return answer({ messages: parsed, totalMessages: parsed.length, startIndex: 0, version });
		}
		const base = (await transport.invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, {
			tabId: "tab-2",
			command,
		} as never)) as { data?: Record<string, unknown> };
		return command.type === "get_state"
			? answer({ ...base.data, sessionId: tab.sessionId, sessionFile: tab.sessionPath, sessionName: tab.title })
			: base;
	};
	const invoke = async (channel: string, ...args: unknown[]): Promise<unknown> => {
		const payload = args[0] as Record<string, unknown> | undefined;
		if (channel === IPC_COMMANDS.GET_TABS) {
			const own = (await (transport.invoke as (...a: unknown[]) => Promise<unknown>)(
				channel,
				...args,
			)) as IpcTabInfo[];
			return [...own, ...tabs.values()];
		}
		if (channel === IPC_COMMANDS.SET_ACTIVE_TAB) await wait(RTT);
		if (channel === IPC_COMMANDS.RPC_COMMAND_FOR_TAB) {
			const tab = tabs.get(String(payload?.tabId));
			if (tab) return rpc(tab, payload?.command as RpcCommand);
		}
		if (channel === IPC_COMMANDS.SESSIONS_TAIL && typeof payload?.sessionPath === "string") {
			await wait(RTT + TAIL);
			const rows = JSON.parse(page(idOf(payload.sessionPath))) as Record<string, unknown>[];
			return {
				sessionPaths: [payload.sessionPath],
				messages: rows.slice(-120).map(({ entryId: _live, ...row }) => row),
			};
		}
		if (channel === IPC_COMMANDS.CLOSE_TAB) {
			const id = typeof args[0] === "string" ? args[0] : String(payload?.tabId);
			const closed = tabs.get(id);
			if (closed) {
				tabs.delete(id);
				// The fixture's own copy must not read as the page's leak.
				pages.delete(closed.sessionId ?? "");
				return true;
			}
		}
		if (channel === IPC_COMMANDS.SPAWN_TAB && typeof payload?.sessionPath === "string") {
			await wait(RTT + OPEN);
			const path = payload.sessionPath;
			const sessionId = idOf(path);
			const info = add(`opened-${sessionId}`, sessionId, path, "starting");
			setTimeout(() => {
				const ready = { ...info, status: "ready" as const };
				tabs.set(info.tabId, ready);
				emit(IPC_EVENTS.TAB_STATUS, ready);
			}, BOOT);
			return { tabId: info.tabId, cwd: PROJECT, sessionPath: path } satisfies IpcSpawnTabResult;
		}
		return (transport.invoke as (...a: unknown[]) => Promise<unknown>)(channel, ...args);
	};
	return { ...transport, invoke: invoke as OmpTransport["invoke"] };
}
