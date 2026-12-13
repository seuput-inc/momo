import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { useGithubImages } from "./github-image";
import { I18nProvider } from "./i18n";

const { document, window, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

function ImageBody({ signed }: { signed?: string }) {
	return useGithubImages("original", signed ? { original: signed } : undefined);
}

it("shares a download, drops a stale signature and retries after a failed read", async () => {
	const pending = Promise.withResolvers<unknown>();
	const command = vi
		.fn()
		.mockResolvedValueOnce({ success: true, data: { dataUrl: "picture" } })
		.mockReturnValueOnce(pending.promise)
		.mockResolvedValueOnce({ success: true, data: { dataUrl: "new" } });
	Object.assign(window, { omp: { rpc: { command } } });
	const host = document.createElement("div");
	const root = createRoot(host);
	const render = (signed?: string) =>
		act(async () => {
			root.render(
				<I18nProvider>
					<ImageBody signed={signed} />
					<ImageBody signed={signed} />
				</I18nProvider>,
			);
		});
	try {
		await render("one");
		expect(host.textContent).toBe("picturepicture");
		expect(command).toHaveBeenCalledTimes(1);
		await render("two");
		expect(host.textContent).toBe("originaloriginal");
		await act(async () => pending.reject(new Error("offline")));
		await render();
		await render("two");
		expect(host.textContent).toBe("newnew");
		await render("one");
		expect(host.textContent).toBe("picturepicture");
		expect(command).toHaveBeenCalledTimes(3);
	} finally {
		await act(async () => root.unmount());
	}
});
