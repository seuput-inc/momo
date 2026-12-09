/**
 * The window's synchronous view of `omp-visual:` addresses: Electron asks `will-frame-navigate`, `will-redirect` and
 * `did-navigate` in the same tick, so these cannot wait for the core. The core reads the same addresses on its own
 * (`named` in `crates/base/src/visuals.rs`, which serves them) and says which session a visual's page belongs in
 * (`visual.show` `session`); nothing else in main parses them.
 */
import { VISUAL_SCHEME } from "../../shared/preview";

/** Which visual and version an `omp-visual:` address names, or null. */
export function parseVisualUrl(url: string): { id: string; version: number } | null {
	try {
		const parsed = new URL(url);
		const match = parsed.protocol === `${VISUAL_SCHEME}:` ? /^v(\d+)-([0-9a-f]{16})$/.exec(parsed.hostname) : null;
		return match ? { id: match[2]!, version: Number(match[1]) } : null;
	} catch {
		return null;
	}
}

/**
 * Whether a page in the visual session, showing visual `shown` (null: an empty document), may go to `to` when
 * the page itself asks: a link, `location`, a form, a meta refresh, a frame's load, a redirect. Only another
 * version of the same visual or an empty document (`about:blank`, `about:srcdoc`, which keep the page's origin
 * and policy) qualify, so nothing the page read leaves in an address. Main's own loads (`loadVisual`, history)
 * never come through here.
 */
export function visualMayNavigate(shown: string | null, to: string): boolean {
	let target: URL;
	try {
		target = new URL(to);
	} catch {
		return false;
	}
	if (target.protocol === "about:") return target.pathname === "blank" || target.pathname === "srcdoc";
	return shown !== null && parseVisualUrl(to)?.id === shown;
}
