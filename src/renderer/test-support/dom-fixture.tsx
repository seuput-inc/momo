import { act, type ReactNode } from "react";
import type { createRoot as createReactRoot, Root } from "react-dom/client";
import { I18nProvider } from "../lib/i18n";
import { flushTimeout } from "./clock";

// Some suites must install linkedom globals before importing react-dom/client.
// Give the caller both cleanup handles before rendering can fail.
export function createDomRoot(document: Document, createRoot: typeof createReactRoot) {
	const container = document.createElement("div");
	document.body.appendChild(container);
	return { container, root: createRoot(container) };
}

export async function mountWithI18n(root: Root, element: ReactNode): Promise<void> {
	await act(async () => {
		root.render(<I18nProvider>{element}</I18nProvider>);
	});
	await flushTimeout();
}

/** React writes to eventPhase, which linkedom exposes as a getter. */
export async function dispatch(target: Pick<EventTarget, "dispatchEvent">, event: Event): Promise<void> {
	Object.defineProperty(event, "eventPhase", { value: 0, writable: true, configurable: true });
	await act(async () => {
		target.dispatchEvent(event);
	});
}
