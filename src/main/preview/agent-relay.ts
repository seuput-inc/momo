/**
 * The relay endpoint check for agent browsing. The extension side of stock omp's browser relay (`tools/browser/relay/`)
 * runs in the shell (`tauri-shell/src/preview/tabs/agent.rs`, B3-53 #444) with the core's rules
 * (`crates/services/src/browsing/relay.rs`); main asks only whether an endpoint the tab's bridge answered may be dialled,
 * for the host end of a paired device's tunnel (`remote/preview-relay-tunnels.ts`).
 */
import { hub, sharedInstance } from "../core/hub";

const instance = sharedInstance("previewRelay");

/**
 * The relay endpoint the bridge returned, accepted only as stock's loopback relay (`http://127.0.0.1:<port>`) with a
 * token (the core decides); anything else, or no answer, is refused so the preview never dials elsewhere.
 */
export function relayExtensionUrl(url: string, token: string): string | null {
	try {
		return hub().callOnce<string | null>(instance, "endpoint", { url, token });
	} catch {
		return null;
	}
}
