import { existsSync } from "node:fs";
import { afterAll, afterEach, describe, type ExpectStatic, it } from "vitest";
import { wrapAgentMessage } from "../../src/shared/agent-control";
import {
	atEnd,
	CARD,
	CARD_FORM,
	CLEANUP_MS,
	type Frame,
	HOLD,
	type Omp,
	type Provider,
	QUICK_STEPS,
	runCleanups,
	STEER_STEPS,
	STEPS,
	startOmp,
	startProvider,
} from "./bridge-agent-mail-stock-harness";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

afterAll(runCleanups, CLEANUP_MS);

// In 52402111304 five receivers ran together and two earlier ones were still open.
// One echo took 18 s. Give each timed turn its own run through teardown, keeping
// the 3 s delivery and agent_end checks. The card cases can still run together.
const stockSuite = describe.skipIf(!existsSync(omp));

type StepCase = "steer" | "follow-up" | "queued steers" | "queued asides" | "live asides";

/** Record only stage names and offsets, never model input or output. */
function observeSteps(provider: Provider, expect: ExpectStatic) {
	const start = performance.now();
	const elapsed = () => performance.now() - start;
	const times = new Map<string, number>();
	function mark(stage: string) {
		if (!times.has(stage)) times.set(stage, elapsed());
	}
	provider.onRequest = (index, body) => {
		mark(`request[${index}]`);
		if (body.includes("follow-later")) mark("follow-up request");
	};
	provider.onFrame = frame => {
		if (frame.type === "tool_execution_start") mark(`${frame.toolCallId} start`);
		if (frame.type === "tool_execution_end") mark(`${frame.toolCallId} end`);
		if (frame.type === "message_end" && frame.message?.role === "assistant" && times.has("call_s3 end"))
			mark("last reply");
		if (frame.type === "agent_end") mark("agent_end");
	};
	const timeline = () => [...times].map(([name, ms]) => `${name} +${Math.round(ms)}ms`).join(", ");
	async function waitFor(stage: string, budget: number, after?: number) {
		const deadline = (after ?? elapsed()) + budget;
		try {
			if (!times.has(stage))
				await expect.poll(() => times.has(stage), { timeout: Math.max(1, deadline - elapsed()) }).toBe(true);
			const at = times.get(stage) ?? Number.POSITIVE_INFINITY;
			// Even if both frames arrived in one poll, charge the gap to the delivery budget.
			if (after !== undefined) expect(at).toBeGreaterThanOrEqual(after);
			expect(at).toBeLessThanOrEqual(deadline);
			return at;
		} catch (cause) {
			throw new Error(`Failed at ${stage} (${budget}ms budget, now +${Math.round(elapsed())}ms): ${timeline()}`, {
				cause,
			});
		}
	}
	return { waitFor, timeline };
}

/**
 * What a message another session's agent sends (`momo_session_send`: stock `prompt` with the `streamingBehavior`
 * main chose) does to a receiver in the middle of a turn, on the installed omp with a scripted provider on loopback (no
 * model spend). The turn takes three steps, one shell call each, then replies.
 *
 * Reported on 12 Nov 2026: what agents sent each other was not delivered right away, and the person pressed 지금 추가
 * 지시 on it. The sender had asked for `follow_up`, which stock holds in the receiver's queue, where the person sees it,
 * until the turn's last reply; a steer is read at the next step. So main steers whatever reaches a running session the
 * sender did not open (`AgentControl.#handSend`), except while that session shows the person a card: stock reads a
 * message main sends as the person's, and closes the card for it.
 *
 * Each case owns its provider, omp, folders and `expect`.
 */
async function busyOmp(
	expect: ExpectStatic,
	options?: { hold: typeof STEPS | typeof QUICK_STEPS | typeof STEER_STEPS },
): Promise<{ provider: Provider; session: Omp; finishSteps(kind: StepCase): Promise<void> }> {
	const provider = await startProvider();
	atEnd(() => provider.close());
	const session = await startOmp(provider, undefined, expect);
	// Stand in for the core's empty work context. Otherwise each step waits for the bridge timeout.
	const replies: Promise<unknown>[] = [];
	session.bridge.onEvent(event => {
		if (event.type === "work_context")
			replies.push(session.bridge.request("work_context.resolve", { id: event.id, note: null }));
	});
	// Stock writes the session file with its first reply; the turn under test comes after it.
	await session.send({ type: "prompt", message: "first" });
	await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(1);
	const { waitFor, timeline } = observeSteps(provider, expect);
	async function finishSteps(kind: StepCase) {
		// Stock emits tool_execution_end before it finishes the step and prepares the next request.
		// Time each step through that request on HTTP, independently of when stdout delivers the tool frames.
		// Request 0 primed the session, 1 started this turn, and 2 must already carry a live steer.
		const second = await waitFor("request[2]", 45_000);
		if (kind === "steer") expect(firstWith(provider, "steer-now"), timeline()).toBe(2);
		const third = await waitFor("request[3]", 45_000, second);
		const finalRequest = await waitFor("request[4]", 45_000, third);
		const reply = await waitFor("last reply", 10_000, finalRequest);
		const delivered = kind === "follow-up" ? await waitFor("follow-up request", 3_000, reply) : reply;
		await waitFor("agent_end", 3_000, delivered);
		if (process.env.MOMO_TEST_SEND_TIMINGS === "1") console.log("[send steps]", kind, timeline());
		expect(ended(session.frames)).toBe(2);
		await Promise.all(replies);
		const ends = session.frames.filter(frame => frame.type === "tool_execution_end");
		expect(ends.map(frame => [frame.toolCallId, frame.isError])).toEqual([
			["call_s1", false],
			["call_s2", false],
			["call_s3", false],
		]);
	}
	await session.send({ type: "prompt", message: options?.hold ?? STEPS });
	await provider.held;
	if (options?.hold) return { provider, session, finishSteps };
	provider.release();
	await waitFor("call_s1 start", 30_000);
	return { provider, session, finishSteps };
}

const ended = (frames: readonly Frame[]) => frames.filter(frame => frame.type === "agent_end").length;

/** The first main-agent request that carries the message. */
const firstWith = (provider: Provider, text: string) => provider.bodies.findIndex(body => body.includes(text));

stockSuite("a message another session sends to a busy receiver on stock omp", () => {
	afterEach(runCleanups, CLEANUP_MS);

	it("as a steer, is read at the next step of the same turn, and no call of the turn is skipped", async ({
		expect,
	}) => {
		const { provider, session, finishSteps } = await busyOmp(expect);
		const answer = await session.send({
			type: "prompt",
			message: wrapAgentMessage("steer-now", "Other"),
			streamingBehavior: "steer",
		});
		expect(answer.success).toBe(true);
		await finishSteps("steer");

		expect(provider.bodies.at(-1)?.match(/steer-now/g)).toHaveLength(1);
		// It rode a step the turn made anyway: three steps and the reply, no extra request.
		expect(provider.turns).toBe(5);
		expect(session.frames.some(frame => frame.type === "queue_update" && frame.followUp?.length)).toBe(false);
	}, 180_000);

	it("as a follow-up, waits in the receiver's queue until the turn's last reply", async ({ expect }) => {
		// A follow-up won't interrupt a shell. Queue it while the first model request is held.
		const { provider, session, finishSteps } = await busyOmp(expect, { hold: QUICK_STEPS });
		await session.send({
			type: "prompt",
			message: wrapAgentMessage("follow-later", "Other"),
			streamingBehavior: "followUp",
		});
		// What the person sees meanwhile: one message waiting in that session's queue.
		expect((await session.send({ type: "get_state" })).data).toMatchObject({ queuedMessageCount: 1 });
		provider.release();
		await finishSteps("follow-up");

		// Read only after the turn's three steps and its reply.
		expect(firstWith(provider, "follow-later")).toBe(5);
		expect(provider.turns).toBe(6);
		expect(provider.bodies[5]?.match(/follow-later/g)).toHaveLength(1);
	}, 180_000);
});

/**
 * Several messages from other sessions reaching one busy receiver (18 Nov 2026, the hub on 0.133.0: six messages from
 * one session sat as "다음 단계 뒤 7" in its queue, and each then cost a model request of its own). Stock's steering
 * queue hands over one steer per step boundary (`steeringMode` one-at-a-time, the default); its `aside` queue hands over
 * every aside waiting there at once and sits in no queue the person sees. The bridge's `agent_control.aside` is what
 * main sends a busy receiver.
 */
stockSuite("several messages other sessions send one busy receiver on stock omp", () => {
	afterEach(runCleanups, CLEANUP_MS);

	const queued = (frames: readonly Frame[]) =>
		Math.max(0, ...frames.filter(frame => frame.type === "queue_update").map(frame => frame.steering?.length ?? 0));
	const firsts = (provider: Provider, prefix: string) => [1, 2, 3].map(n => firstWith(provider, `${prefix}-${n}`));

	/** A receiver in the middle of one long reply: its model request is held until `release`, no tool step. */
	async function replying(expect: ExpectStatic): Promise<{ provider: Provider; session: Omp }> {
		const provider = await startProvider();
		atEnd(() => provider.close());
		const session = await startOmp(provider, undefined, expect);
		await session.send({ type: "prompt", message: HOLD });
		await provider.held;
		return { provider, session };
	}

	async function steer(expect: ExpectStatic, session: Omp, text: string): Promise<void> {
		const message = wrapAgentMessage(text, "Other");
		expect((await session.send({ type: "prompt", message, streamingBehavior: "steer" })).success).toBe(true);
	}
	async function aside(expect: ExpectStatic, session: Omp, text: string): Promise<void> {
		const message = wrapAgentMessage(text, "Other");
		expect(await session.bridge.request("agent_control.aside", { message })).toEqual({});
	}

	it("as steers during one reply with no tool step, wait in the person's queue and cost one model request each", async ({
		expect,
	}) => {
		const { provider, session } = await replying(expect);
		for (const n of [1, 2, 3]) await steer(expect, session, `steer-${n}`);
		expect(queued(session.frames)).toBe(3);
		provider.release();
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(1);
		// Request 0 is the held reply; each steer then rode a request of its own.
		expect(firsts(provider, "steer")).toEqual([1, 2, 3]);
		expect(provider.turns).toBe(4);
	}, 180_000);

	it("as asides during one reply with no tool step, are read together in one request and never queued", async ({
		expect,
	}) => {
		const { provider, session } = await replying(expect);
		for (const n of [1, 2, 3]) await aside(expect, session, `aside-${n}`);
		provider.release();
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(1);
		expect(firsts(provider, "aside")).toEqual([1, 1, 1]);
		expect(provider.turns).toBe(2);
		expect(queued(session.frames)).toBe(0);
		expect(session.frames.some(frame => frame.type === "queue_update" && frame.followUp?.length)).toBe(false);
	}, 180_000);

	it("as steers during a turn of tool steps, are read one per step", async ({ expect }) => {
		const { provider, session, finishSteps } = await busyOmp(expect, { hold: STEER_STEPS });
		for (const n of [1, 2, 3]) await steer(expect, session, `step-steer-${n}`);
		provider.release();
		await finishSteps("queued steers");
		expect(firsts(provider, "step-steer")).toEqual([2, 3, 4]);
		expect(provider.turns).toBe(5);
	}, 180_000);

	it("as asides during a turn of tool steps, are read together at the next step, and no call is skipped", async ({
		expect,
	}) => {
		// An urgent aside backgrounds a running shell at the tool batch's next 250 ms peek, so asides sent one by one
		// during a shell call can straddle a step boundary: all three are queued while the step's model request is held.
		const { provider, session, finishSteps } = await busyOmp(expect, { hold: STEPS });
		for (const n of [1, 2, 3]) await aside(expect, session, `step-aside-${n}`);
		provider.release();
		await finishSteps("queued asides");
		expect(firsts(provider, "step-aside")).toEqual([2, 2, 2]);
		expect(provider.turns).toBe(5);
		expect(queued(session.frames)).toBe(0);
	}, 180_000);

	it("as asides sent one by one during a running shell step, each reaches the model once, in order", async ({
		expect,
	}) => {
		const { provider, session, finishSteps } = await busyOmp(expect);
		const texts = [1, 2, 3].map(n => `live-aside-${n}`);
		for (const text of texts) await aside(expect, session, text);
		await finishSteps("live asides");
		// Whatever batches they ride (each may background the running shell): the order they first reached the model,
		// and each once in what the model read last.
		const arrivals = provider.bodies.flatMap((body, i) =>
			texts
				.filter(text => body.includes(text) && !provider.bodies[i - 1]?.includes(text))
				.sort((a, b) => body.indexOf(a) - body.indexOf(b)),
		);
		expect(arrivals).toEqual(texts);
		const last = provider.bodies.at(-1) ?? "";
		expect(texts.map(text => last.split(text).length - 1)).toEqual([1, 1, 1]);
		expect(queued(session.frames)).toBe(0);
	}, 180_000);

	it("sends an idle receiver nothing and says so, so main starts its turn with a prompt", async ({ expect }) => {
		const provider = await startProvider();
		provider.release();
		atEnd(() => provider.close());
		const session = await startOmp(provider, undefined, expect);
		const message = wrapAgentMessage("idle-aside", "Other");
		expect(await session.bridge.request("agent_control.aside", { message })).toEqual({ idle: true });
		expect(provider.turns).toBe(0);
	}, 180_000);
});

stockSuite.concurrent("a message another session sends while the receiver shows the person a card", () => {
	const isCard = (frame: Frame) =>
		frame.type === "extension_ui_request" &&
		(frame.method === "form"
			? frame.html === CARD_FORM
			: frame.method === "select" &&
				frame.options?.length === 2 &&
				frame.options[0] === "A" &&
				frame.options[1] === "B");
	const answerCard = (session: Omp, card: Frame) =>
		session.write({
			type: "extension_ui_response",
			id: card.id,
			...(card.method === "form" ? { data: { pick: "a" } } : { value: "A" }),
		});
	const askResult = (frames: readonly Frame[]) =>
		JSON.stringify(
			frames.find(frame => frame.type === "tool_execution_end" && frame.toolCallId === "call_ask")?.result,
		);

	async function cardOpen(expect: ExpectStatic): Promise<{ provider: Provider; session: Omp; card: Frame }> {
		const provider = await startProvider();
		provider.release();
		atEnd(() => provider.close());
		const session = await startOmp(provider, undefined, expect);
		await session.send({ type: "prompt", message: CARD });
		await expect.poll(() => session.frames.some(isCard), { timeout: 30_000 }).toBe(true);
		return { provider, session, card: session.frames.find(isCard) as Frame };
	}

	it("as a steer, closes the card, and the model reads the message instead of the person's answer", async ({
		expect,
	}) => {
		const { provider, session, card } = await cardOpen(expect);
		await session.send({
			type: "prompt",
			message: wrapAgentMessage("steer-card", "Other"),
			streamingBehavior: "steer",
		});
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(1);
		expect(
			session.frames.some(
				frame => frame.type === "extension_ui_request" && frame.method === "cancel" && frame.targetId === card.id,
			),
		).toBe(true);
		expect(askResult(session.frames)).toContain("Ask interrupted by message");
		expect(firstWith(provider, "steer-card")).toBe(1);
	}, 180_000);

	it("as a follow-up, leaves the card to the person and is read after the turn their answer goes on with", async ({
		expect,
	}) => {
		const { provider, session, card } = await cardOpen(expect);
		await session.send({
			type: "prompt",
			message: wrapAgentMessage("follow-card", "Other"),
			streamingBehavior: "followUp",
		});
		answerCard(session, card);
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(1);
		expect(session.frames.some(frame => frame.type === "extension_ui_request" && frame.method === "cancel")).toBe(
			false,
		);
		expect(askResult(session.frames)).toContain("User answers");
		// Requests: the card, the answer, then the message.
		expect(firstWith(provider, "follow-card")).toBe(2);
	}, 180_000);

	it("as an aside, leaves the card to the person and is read at the step right after their answer", async ({
		expect,
	}) => {
		const { provider, session, card } = await cardOpen(expect);
		const message = wrapAgentMessage("aside-card", "Other");
		expect(await session.bridge.request("agent_control.aside", { message })).toEqual({});
		answerCard(session, card);
		await expect.poll(() => ended(session.frames), { timeout: 30_000 }).toBe(1);
		expect(session.frames.some(frame => frame.type === "extension_ui_request" && frame.method === "cancel")).toBe(
			false,
		);
		expect(askResult(session.frames)).toContain("User answers");
		// Requests: the card, then the answer together with the message.
		expect(firstWith(provider, "aside-card")).toBe(1);
	}, 180_000);
});
