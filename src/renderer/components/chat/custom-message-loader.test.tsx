import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { MessageBubble, preloadStatusLines } from "./MessageBubble";
import { WorkNotes } from "./work/WorkNotes";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

const chunk = vi.hoisted(() => ({
	requested: Promise.withResolvers<void>(),
	release: Promise.withResolvers<void>(),
	hold: false,
	loads: 0,
}));
vi.mock("./CustomMessageCard", async original => {
	chunk.loads++;
	chunk.requested.resolve();
	if (chunk.hold) await chunk.release.promise;
	return original();
});

const note: AgentMessage = {
	role: "custom",
	customType: "irc:incoming",
	details: { from: "Reviewer", message: "Review ready\n**Passed**" },
	content: "Internal envelope",
};

function Transcript({ onRender }: { onRender: () => void }) {
	onRender();
	return (
		<I18nProvider>
			<MessageBubble message={{ ...note, display: false }} />
			<MessageBubble message={{ role: "custom", customType: "recap", content: "Review started" }} />
			<MessageBubble
				message={{
					role: "custom",
					customType: "async-result",
					content: "Job output",
					details: { jobs: [{ jobId: "job-1", type: "bash", status: "failed", label: "Check" }] },
				}}
			/>
			<WorkNotes messages={[note]} />
		</I18nProvider>
	);
}

it("loads no card for folded notes and keeps their text visible through the first open", async () => {
	await preloadMarkdownPipeline();
	const onRender = vi.fn();
	const container = document.createElement("div");
	document.body.append(container);
	const root = createRoot(container);
	try {
		await act(async () => root.render(<Transcript onRender={onRender} />));
		await act(async () => vi.dynamicImportSettled());
		expect(chunk.loads).toBe(0);
		expect(container.textContent).toContain("Review started");
		expect(container.textContent).toContain("Background job failed");
		const line = container.querySelector<HTMLButtonElement>(".omp-work-notes-line");
		expect(line?.textContent).toContain("Review ready");
		expect(container.textContent).not.toContain("Passed");

		chunk.hold = true;
		await act(async () => line?.click());
		await chunk.requested.promise;
		expect(container.querySelector("strong")?.textContent).toBe("Passed");
		expect(container.textContent).not.toContain("Internal envelope");

		await act(async () => {
			chunk.release.resolve();
			await preloadStatusLines();
		});
		expect(container.querySelector(".omp-work-notes-line")).toBe(line);
		expect(container.textContent).toContain("IRC ← Reviewer");
		expect(container.querySelector("strong")?.textContent).toBe("Passed");
		expect(onRender).toHaveBeenCalledTimes(1);
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={note} />
			</I18nProvider>,
		);
		expect(html).toContain("IRC ← Reviewer");
		expect(chunk.loads).toBe(1);
	} finally {
		chunk.release.resolve();
		await act(async () => root.unmount());
		container.remove();
	}
});
