import { parseHTML } from "linkedom";
import { act } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, expect, it, vi } from "vitest";
import * as chunks from "../../lib/chunk-load";
import { createDomRoot } from "../../test-support/dom-fixture";
import * as web from "../../web/runtime";
import type { WsConnectionState } from "../../web/ws-transport";
import { useViewChunk, viewChunk } from "./view-chunk";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
const { createRoot } = await import("react-dom/client");

afterEach(() => vi.restoreAllMocks());

function Slot({ content, open }: { content: ReturnType<typeof viewChunk<{ label: string }>>; open: boolean }) {
	const view = useViewChunk(content, open);
	return <span>{view?.label ?? "preview"}</span>;
}

it("shares one request through a reconnect and keeps a loaded view available during its exit", async () => {
	const reconnect = new Set<(state: WsConnectionState) => void>();
	vi.spyOn(web, "webRuntime").mockReturnValue({
		onConnectionState: listener => {
			reconnect.add(listener);
			return () => {
				reconnect.delete(listener);
			};
		},
	} as web.WebRuntime);
	const firstTry = Promise.withResolvers<never>();
	const load = vi.spyOn(chunks, "loadChunk").mockImplementationOnce(() => firstTry.promise);
	const content = viewChunk(async () => ({ label: "ready" }));
	const { root, container } = createDomRoot(document, createRoot);
	try {
		await act(async () => root.render(<Slot content={content} open={false} />));
		expect(load).not.toHaveBeenCalled();
		const pending = content.preload();
		expect(content.preload()).toBe(pending);
		await act(async () =>
			root.render(
				<>
					<Slot content={content} open />
					<Slot content={content} open />
				</>,
			),
		);
		expect(load).toHaveBeenCalledTimes(1);
		expect(reconnect.size).toBe(1);
		expect(container.textContent).toBe("previewpreview");
		await act(async () => {
			firstTry.reject(new TypeError("Importing a module script failed."));
			await expect(pending).rejects.toBeInstanceOf(TypeError);
		});
		expect(container.textContent).toBe("previewpreview");
		await act(async () => {
			for (const listener of reconnect) listener("open");
			await content.preload();
		});
		expect(load).toHaveBeenCalledTimes(2);
		expect(reconnect.size).toBe(0);
		expect(container.textContent).toBe("readyready");
		await act(async () => root.render(<Slot content={content} open={false} />));
		expect(container.textContent).toBe("ready");
		expect(renderToStaticMarkup(<Slot content={content} open />)).toBe("<span>ready</span>");
	} finally {
		await act(async () => root.unmount());
		container.remove();
	}
});

it("cancels interaction retries when the last interested row closes", async () => {
	const failed = Promise.withResolvers<never>();
	const load = vi.spyOn(chunks, "loadChunk").mockImplementationOnce(() => failed.promise);
	const view = viewChunk(async () => ({}));
	const stop = view.subscribe(vi.fn());
	const pending = view.preload();
	failed.reject(new TypeError("Importing a module script failed."));
	await expect(pending).rejects.toBeInstanceOf(TypeError);
	stop();
	window.dispatchEvent(new Event("keydown"));
	expect(load).toHaveBeenCalledTimes(1);
	await view.preload();
	expect(load).toHaveBeenCalledTimes(2);
});
