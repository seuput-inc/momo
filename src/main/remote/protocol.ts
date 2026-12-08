/**
 * Message shapes main reads after the core validates the hello and negotiates link capabilities:
 * requests, answers and events on a link.
 *
 * Version 2 has no pairing: who may connect is the host's Tailscale check
 * (`tailscale whois` of the peer's tailnet address), and each side pins the
 * other's static key on first contact (the host per Tailscale node).
 */
import { z } from "zod";

/**
 * Why a host refused a connection (`auth-fail` or a probe's `error`):
 * - `not_tailnet`: the peer's address is no tailnet address;
 * - `no_identity`: Tailscale cannot say whose node it is (unknown, or a tagged node);
 * - `not_allowed`: the node's login is not on the host's allowed list;
 * - `blocked`: the host blocked this node;
 * - `declined`: the host's user declined (or did not answer) the new device;
 * - `key_mismatch`: this node, or this device id, is pinned to another key on the host;
 * - `protocol`: a handshake the host does not speak.
 */
export const REFUSAL_CODES = [
	"not_tailnet",
	"no_identity",
	"not_allowed",
	"blocked",
	"declined",
	"key_mismatch",
	"protocol",
] as const;
export type RefusalCode = (typeof REFUSAL_CODES)[number];

/**
 * `slimEvents`: the device rebuilds slimmed `events` and `subagentFrame` messages (`link-events.ts`). It is a
 * capability of the hello, not a `PROTOCOL_VERSION` bump, because a host and a device must agree on the version
 * exactly: a bump would lock every older device out. A hello without it (an older device) gets whole frames, and an
 * older host ignores it.
 *
 * `slimProgress` (only ever sent with `slimEvents`): the device also rebuilds a subagent's `AgentProgress` snapshots
 * sent once or as a delta against the last one of the same subagent (in `subagent_progress` frames and in the task
 * tool's `tool_execution_update` `details.progress`), and takes `subagentFrame` tab events as arrays, one per flush.
 * A device that sent only `slimEvents` (v0.46.0) cannot read either, so it keeps single, whole frames.
 *
 * `slimAutopilot` (only ever sent with `slimEvents`): the device also rebuilds an `autopilot_update` status sent as a
 * delta against the last one of its tab (`link-events.ts`). A device without it (v0.52.7 and older) gets whole ones.
 *
 * `slimEnds` (only ever sent with `slimEvents`): the device also resolves a `message_end` or `agent_end` message sent
 * as a reference to the same message this connection already carried whole (`link-events.ts`). A device without it
 * (v0.53.0 and older) gets every message whole.
 *
 * `slimReadGroups` (only ever sent with `slimEnds`): such a reference may also carry `reads`, the read groups the
 * bridge adds to a committed reply's read calls. A device without it (v0.54.0) parses a reference strictly, so it
 * gets those replies whole.
 *
 * `slimEndFields` (only ever sent with `slimEnds`): such a reference may also carry `set` and `unset`, the top-level
 * fields stock changed after the message crossed (every reply's `completedAt`). A device without it (v0.56.0 and
 * older) parses a reference strictly, so it gets those messages whole.
 *
 * `slimAutopilotReads` (only ever sent with `slimAutopilot`): the device also rebuilds a `get_autopilot` answer sent as
 * a numbered delta against an earlier answer of this connection (`remote/host_tabs.rs` `encode_read`), and asks again with
 * `fresh` when it holds no such answer. A device without it (v0.58.0 and older) gets the whole status.
 *
 * `slimToolResults` (only ever sent with `slimEnds`): the device also rebuilds a tool result's `message_start` sent
 * as `{"~tool": toolCallId}` beside the fields its `tool_execution_end` did not carry: stock puts the same `content`
 * and `details` in both. A device without it (v0.54.0 and older) gets every tool result twice.
 *
 * `slimListReads` (only ever sent with `slimAutopilotReads`): the device also rebuilds a `get_available_commands`
 * answer and a `get_transcript_page` read from the end (`encoded_read_key`) sent as numbered deltas the same way. A
 * device without it (v0.59.1 and older) gets them whole.
 *
 * `slimShiftedReads` (only ever sent with `slimListReads`): such a delta's list may also be compared at an offset
 * (`shift`), as a running session's tail page starts later on each read. A device without it (v0.60.0) would read
 * the items at the wrong place, so its lists are compared index by index.
 *
 * `slimSettingsReads` (only ever sent with `slimListReads`): the device also rebuilds the reads Settings makes each
 * time it opens on a host's tab (`get_providers`, `get_settings_schema`, `get_model_roles`, `get_settings`) sent as
 * numbered deltas. A device without it (v0.61.3 and older) gets them whole.
 *
 * `slimRosterReads` (only ever sent with `slimListReads`): the device also rebuilds a `get_subagents` answer sent as a
 * numbered delta. A running turn with live subagents polls it every 3 s (about 32 KB each). A device without it
 * (v0.61.4 and older) gets it whole.
 *
 * `slimJobsReads` (only ever sent with `slimListReads`): the device also rebuilds a `get_jobs` answer sent as a
 * numbered delta, a changed row as its changed fields. The jobs poll asks it while a turn runs (about 23 KB each). A
 * device without it (v0.65.0 and older) gets it whole.
 *
 * `slimToolOutputs` (only ever sent with `slimEvents`): the device also rebuilds a `tool_execution_update` whose
 * running output, stock's whole text so far in every update, crosses as what follows the call's last update
 * (`{"~output": {from, add}}`). A device without it (v0.61.6 and older) gets every update's whole output.
 *
 * `slimToolArgs` (only ever sent with `slimEvents`): the device also rebuilds a `tool_execution_update` whose `args`
 * cross as `{"~args": true}`, the arguments the call's start or last update already carried: stock repeats a running
 * call's whole arguments in every update (a task call's assignments, several KB, with each progress snapshot). A
 * device without it (v0.64.0 and older) gets them in every update.
 *
 * `deflate`: the device reads a frame deflated on its own (`Link.deflateSent`, wire.ts), so the host deflates every
 * message of 1 KB or more it sends that connection: JSON shrinks about 3x, and a host sent a device 9.7 MB in 18
 * minutes on 23 Oct 2026, one Autopilot status read 322 KB. Independent of the slim flags. A device without it
 * (v0.61.9 and older) gets every frame as JSON.
 *
 * `deflateContext` (only ever sent with `deflate`): the device also reads a frame deflated against the last 32 KB of
 * the frames deflated so before it (`Link.deflateSent({context: true})`), so the host sends every message of 64 bytes
 * or more that way when that makes it smaller, and the rest (a ping, a pong, what deflate cannot shrink) as JSON: a
 * live stream repeats most of its last frames (progress snapshots, keys, output lines), which a frame deflated on its
 * own cannot use, and frames under 1 KB were not deflated at all. Four subagents streaming crossed in 3 to 4 times
 * fewer bytes (28 Oct 2026). A device without it (v0.79.0 and older) gets each frame deflated on its own.
 *
 * `slimSessionLists` (independent of the others): the device keeps the host's session list as a numbered copy
 * (`shared/session-list-delta.ts`), so the host's `sessions.changed` event carries what changed since the version it
 * last sent, and a `sessions.list` read with `versioned` gets that version beside the rows. A device without it gets
 * a bare event and reads the whole list again (128 KB of JSON on this Mac, 30 Oct 2026, for each of its windows).
 */
export interface LinkSlim {
	events: boolean;
	progress: boolean;
	autopilot: boolean;
	ends: boolean;
	readGroups: boolean;
	toolResults: boolean;
	endFields: boolean;
	autopilotReads: boolean;
	listReads: boolean;
	shiftedReads: boolean;
	settingsReads: boolean;
	rosterReads: boolean;
	jobsReads: boolean;
	toolOutputs: boolean;
	toolArgs: boolean;
	deflate: boolean;
	deflateContext: boolean;
	sessionLists: boolean;
}

/** Each capability's name in the host's `open` log line (`slim`). */
export const SLIM_LOG_NAMES: Readonly<Record<keyof LinkSlim, string>> = {
	events: "events",
	progress: "progress",
	autopilot: "autopilot",
	ends: "ends",
	readGroups: "reads",
	toolResults: "tools",
	endFields: "fields",
	autopilotReads: "status",
	listReads: "lists",
	shiftedReads: "shift",
	settingsReads: "settings",
	rosterReads: "roster",
	jobsReads: "jobs",
	toolOutputs: "outputs",
	toolArgs: "args",
	deflate: "deflate",
	deflateContext: "context",
	sessionLists: "sessions",
};

export const WireRequest = z.object({
	t: z.literal("req"),
	id: z.number().int().nonnegative(),
	epoch: z.uuid().optional(),
	method: z.string().min(1).max(128),
	params: z.unknown(),
});

/**
 * The device gave up on request `id` (its deadline passed): a host that can still stop the read behind it does
 * (`HostServices.call`'s signal); a write that started runs to its end, and an older host ignores the frame.
 */
export const WireCancel = z.object({ t: z.literal("cancel"), id: z.number().int().nonnegative() });

/**
 * The tab that holds a session a `tab.open` was refused for (`session_open_in_tab`): its device, its rtab and the name
 * the host knows that device by, so the device shows that tab, or says where the session is open, instead of an error
 * tab. A host older than the field sends none.
 */
export const TabHolder = z.object({
	device: z.string().min(1).max(128),
	rtab: z.string().min(1).max(128),
	name: z.string().max(128),
});
export type TabHolder = z.infer<typeof TabHolder>;

/** The holder a failed call carries (`RemoteError.holder` on a device, the thrown error on the host), if well formed. */
export function tabHolderOf(error: unknown): TabHolder | null {
	const holder = typeof error === "object" && error !== null && "holder" in error ? error.holder : undefined;
	const parsed = TabHolder.safeParse(holder);
	return parsed.success ? parsed.data : null;
}

export const WireResponse = z.discriminatedUnion("ok", [
	z.object({ t: z.literal("res"), id: z.number(), ok: z.literal(true), result: z.unknown() }),
	z.object({
		t: z.literal("res"),
		id: z.number(),
		ok: z.literal(false),
		// `holder` is read with `tabHolderOf`: a malformed one from a newer host must not drop the whole answer.
		error: z.object({ code: z.string(), message: z.string(), holder: z.unknown().optional() }),
	}),
]);

export const WireEvent = z.object({ t: z.literal("evt"), event: z.string().min(1).max(128), data: z.unknown() });
