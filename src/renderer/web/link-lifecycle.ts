import type { WsTransport } from "./ws-transport";

/** A restored page need not get another visibilitychange. Keep the socket's presence and wake together, even
 * when a browser only dispatches pageshow (back-forward cache) or focus (unlock). */
export function watchPageLink(
	transport: WsTransport,
	page: EventTarget & { readonly visibilityState: DocumentVisibilityState } = document,
	view: EventTarget = window,
): () => void {
	const hide = () => transport.setPresence(false);
	const wake = () => transport.wake();
	const changed = () => (page.visibilityState === "visible" ? wake() : hide());
	const events = new AbortController();
	const options = { signal: events.signal };
	page.addEventListener("visibilitychange", changed, options);
	page.addEventListener("freeze", hide, options);
	page.addEventListener("resume", wake, options);
	view.addEventListener("pagehide", hide, options);
	for (const type of ["online", "pageshow", "focus"]) view.addEventListener(type, wake, options);
	return () => events.abort();
}
