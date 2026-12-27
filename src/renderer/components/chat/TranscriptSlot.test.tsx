import { act, Profiler } from "react";
import { afterEach, expect, it, vi } from "vitest";
import * as chunks from "../../lib/chunk-load";
import { loadWordFade, preloadMarkdownPipeline } from "../../lib/markdown";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { useUiStore } from "../../stores/ui";
import { host, installOmp, mount, resetStream, unmount } from "./ChatStream.stream-fixture";
import { FirstTranscriptRows, TranscriptSlot } from "./TranscriptSlot";
import { transcript } from "./transcript-chunks";

afterEach(async () => {
	await unmount();
	resetStream();
	vi.restoreAllMocks();
});

it("keeps spoken narration through message_end but never draws private reasoning or prompt wrappers", async () => {
	installOmp();
	await mount(
		<FirstTranscriptRows
			messages={[
				{
					role: "user",
					content: "Visible prompt\n\n<momo-bot-note>\nprivate note\n</momo-bot-note>",
					timestamp: 1,
				},
				{
					role: "assistant",
					content: [
						{ type: "thinking", thinking: "private reasoning" },
						{ type: "thinking", narration: true, thinking: "Visible reply" },
					],
					timestamp: 2,
				},
			]}
		/>,
	);
	expect(host.textContent).toContain("Visible prompt");
	expect(host.textContent).toContain("Visible reply");
	expect(host.textContent).not.toMatch(/private|momo-bot-note/);
});

it("draws Home, the wait, live words and even message_end before the virtual window arrives", async () => {
	installOmp();
	await Promise.all([preloadMarkdownPipeline(), loadWordFade()]);
	useUiStore.setState({ transcriptDetail: "compact" });
	useSessionStore.setState({ status: "ready" });
	const stalled = Promise.withResolvers<never>();
	const load = vi.spyOn(chunks, "loadChunk").mockImplementationOnce(() => stalled.promise);
	const frames: string[] = [];
	const refaded: string[] = [];
	await mount(
		<Profiler
			id="cold"
			onRender={() => {
				frames.push(host.textContent ?? "");
				// A newly mounted data-word starts transparent, even when textContent is already correct.
				const word = host.querySelector(".omp-streaming [data-word]");
				if (word) refaded.push(word.textContent ?? "");
			}}
		>
			<TranscriptSlot />
		</Profiler>,
	);
	expect(host.querySelectorAll(".omp-starter-card")).toHaveLength(4);
	const frame = host.querySelector(".omp-transcript-editorial");
	const announcer = host.querySelector("[data-turn-end-announcer]");
	expect(frame).not.toBeNull();
	expect(announcer).not.toBeNull();
	expect(load).not.toHaveBeenCalled();
	await act(async () => {
		useSessionStore.setState({ isStreaming: true, awaitingModelSince: Date.now() });
		useMessagesStore.setState({ liveMessages: [{ role: "user", content: "First question", timestamp: 1 }] });
	});
	expect(load).toHaveBeenCalledTimes(1);
	expect(host.textContent).toContain("First question");
	expect(host.querySelector("[data-awaiting-card]")).not.toBeNull();
	const shell = { role: "assistant" as const, timestamp: 2, content: [] };
	await act(async () => useMessagesStore.setState({ streamingMessage: shell, streamingThinking: "private thoughts" }));
	expect(host.textContent).not.toContain("private thoughts");
	expect(host.querySelector("[data-pending]")).not.toBeNull();
	frames.length = 0;
	await act(async () => {
		useMessagesStore.setState({ streamingText: "First word" });
		useSessionStore.setState({ awaitingModelSince: null });
	});
	expect(host.querySelector(".omp-streaming")?.textContent).toContain("First word");
	expect(host.querySelector("[data-awaiting-card]")).toBeNull();
	// A run can deliver a complete reply and then start another while an offline asset is still waiting.
	await act(async () => {
		useMessagesStore.setState({
			messages: [
				{ role: "user", content: "First question", timestamp: 1 },
				{ ...shell, content: "First word\n\nNO_REPLY" },
			],
			liveMessages: [],
			streamingMessage: null,
			streamingText: "",
		});
		useSessionStore.setState({ isStreaming: false });
	});
	expect(host.textContent).toContain("First word");
	expect(host.textContent).not.toContain("NO_REPLY");
	expect(transcript.current()).toBeUndefined();
	await act(async () => {
		useSessionStore.setState({ isStreaming: true });
		useMessagesStore.setState({ streamingMessage: { ...shell, timestamp: 3 }, streamingText: "Live again" });
		stalled.reject(new TypeError("Importing a module script failed."));
	});
	expect(host.querySelector(".omp-streaming")?.textContent).toContain("Live again");
	expect(frames.length).toBeGreaterThan(0);
	expect(frames.every(text => text.includes("First word"))).toBe(true);
	frames.length = 0;
	await act(async () => {
		window.dispatchEvent(new Event("pointerdown"));
		await vi.dynamicImportSettled();
	});
	expect(transcript.current()).toBeDefined();
	expect(host.querySelector(".omp-transcript-editorial")).toBe(frame);
	expect(host.querySelector("[data-turn-end-announcer]")).toBe(announcer);
	expect(host.querySelector(".omp-transcript-canvas")).not.toBeNull();
	expect(frames.length).toBeGreaterThan(0);
	expect(frames, "the reply must be present in every commit").toEqual(
		frames.map(() => expect.stringContaining("Live again")),
	);
	expect(host.querySelector(".omp-streaming [data-word-fade]")).not.toBeNull();
	expect(refaded, "words already shown must never restart their fade").toEqual([]);
});
