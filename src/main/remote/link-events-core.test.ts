/**
 * The link's event encoding in the real momo-core binary (native-rust ledger R4, `crates/remote/src/remote/events/`)
 * against the TypeScript in `link-events.ts`: every call the TypeScript tests made (`link-events.test.ts`,
 * `link-slim.test.ts` (captured as `message-update-slim`; `subagent-frames` holds the deleted batcher's rows), the deleted `frame-bookkeeping.test.ts`, the installed omp's run of
 * `link-events-stock.test.ts` and the traffic rig's streams of `link-traffic-report.test.ts`, captured by
 * `link-events-capture.ts`) is made again on the core, which must answer the very JSON text the TypeScript gave and
 * send the very tab events. The host's sender and read chains are the core's alone since R-H (`remote/host_tabs.rs`):
 * their rows are replayed on the core only.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { gunzipSync } from "node:zlib";
import { describe, expect, it } from "vitest";
import type { AgentSessionEvent, SubagentFrame } from "../../shared/rpc-types";
import { core } from "../core/process";
import {
	createLinkEventDecoder,
	createLinkEventEncoder,
	createMessageUpdateSlimmer,
	slimMessageUpdate,
	slimSubagentFrame,
	type WireSubagentFrame,
} from "./link-events";
import { CAPTURED_DIR, type Row } from "./link-events-capture";

const FILES = [
	"link-events",
	"message-update-slim",
	"subagent-frames",
	"frame-bookkeeping",
	"link-events-stock",
	"link-traffic-report",
];

/** Rows whose TypeScript is gone: the second suite still replays them on the core. */
const CORE_ONLY: ReadonlySet<string> = new Set(["sender", "readEncoder", "readDecoder"]);

/**
 * Pure calls whose rule is the core's alone: the request bookkeeping leaves every frame in the lane
 * (`agentctl/src/sidecar/stream.rs`, `without_bookkeeping`) and a subagent's event in `slim_subagent_frame`, so the
 * TypeScript keeps no copy of it. The second suite still replays them on the core.
 */
const CORE_ONLY_OPS: ReadonlySet<string> = new Set(["withoutFrameBookkeeping", "slimSubagentFrame"]);

const rowsOf = (name: string): Row[] =>
	(JSON.parse(gunzipSync(readFileSync(join(CAPTURED_DIR, `${name}.json.gz`))).toString("utf8")) as { rows: Row[] })
		.rows;

interface Answer {
	out: string | null;
	sends: Array<{ name: string; arg: string }>;
}

type Event = AgentSessionEvent;

/** What the TypeScript as it is now gives for a row's calls, as the capture spelled it. */
function typeScript(row: Row): Answer[] {
	const text = (value: unknown): string | null => JSON.stringify(value) ?? null;
	const answers: Answer[] = [];
	const options = (row.options ?? {}) as Record<string, boolean>;
	const encoder = row.kind === "encoder" ? createLinkEventEncoder(options) : null;
	const decoder = row.kind === "decoder" ? createLinkEventDecoder() : null;
	const slimmer = row.kind === "slimmer" ? createMessageUpdateSlimmer() : null;
	for (const op of row.ops) {
		const input = op.in;
		let out: string | null = null;
		if (encoder)
			out = text(
				op.op === "events" ? encoder.events(input as Event[]) : encoder.subagentFrame(input as SubagentFrame),
			);
		else if (decoder)
			out = text(
				op.op === "events" ? decoder.events(input as Event[]) : decoder.subagentFrame(input as WireSubagentFrame),
			);
		else if (slimmer) out = text(slimmer(input as Event[]));
		else if (op.op === "slimMessageUpdate")
			out = text(slimMessageUpdate(input as Extract<Event, { type: "message_update" }>));
		else if (op.op === "slimSubagentFrame") out = text(slimSubagentFrame(input as SubagentFrame));
		answers.push({ out, sends: [] });
	}
	return answers;
}

describe("the captured rows", () => {
	it.each(FILES)("are what %s's TypeScript gives today, so the core is held to the encoding in use", name => {
		const differences: string[] = [];
		for (const row of rowsOf(name)) {
			// The host's sender and read chains have only the core's copy since R-H (`remote/host_tabs.rs`).
			if (CORE_ONLY.has(row.kind)) continue;
			for (const [index, answer] of typeScript(row).entries()) {
				const op = row.ops[index];
				if (op?.op === "encodedReadKey" || CORE_ONLY_OPS.has(op?.op ?? "")) continue;
				const sends = (op?.sends ?? []).map(({ name: event, arg }) => ({ name: event, arg }));
				if (answer.out !== (op?.out ?? null) || JSON.stringify(answer.sends) !== JSON.stringify(sends))
					differences.push(`${row.test} [${row.kind}] op ${index} ${op?.op}`);
			}
		}
		// A change to the TypeScript encoding: write the rows again (link-events-capture.ts) and port it to the Rust.
		expect(differences.slice(0, 5)).toEqual([]);
	});
});

describe("the core's link event encoding", () => {
	it.each(FILES)(
		"answers every call %s's TypeScript made with the same JSON text",
		async name => {
			const differences: string[] = [];
			let calls = 0;
			for (const row of rowsOf(name)) {
				const { result } = await core().call<{ stream: number }>("remote.events.open", {
					kind: row.kind,
					options: row.options,
					epoch: row.epoch,
				});
				for (const [index, op] of row.ops.entries()) {
					const { result: answer } = await core().call<Answer>("remote.events.call", {
						stream: result.stream,
						op: op.op,
						...("in" in op ? { in: op.in } : {}),
						fresh: op.fresh === true,
						oks: (op.sends ?? []).map(send => send.ok),
					});
					calls++;
					const sends = (op.sends ?? []).map(({ name: event, arg }) => ({ name: event, arg }));
					if ((answer.out ?? null) !== (op.out ?? null) || JSON.stringify(answer.sends) !== JSON.stringify(sends))
						differences.push(`${row.test} [${row.kind}] op ${index} ${op.op}`);
				}
				await core().call("remote.events.close", { stream: result.stream });
			}
			expect(calls).toBeGreaterThan(0);
			expect(differences.slice(0, 5)).toEqual([]);
		},
		300_000,
	);
});
