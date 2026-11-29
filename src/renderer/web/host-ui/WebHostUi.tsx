import { Suspense, useEffect, useRef } from "react";
import { previewUrl } from "../../../shared/preview";
import { useOverlayPresence } from "../../hooks/use-overlay-presence";
import { lazyChunk } from "../../lib/chunk-load";
import { translate } from "../../lib/i18n";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { registerWebHostHooks } from "../host-hooks";
import { webRuntime } from "../runtime";
import { type HostPrompt, useHostUiStore } from "./host-ui-store";

const HostPromptSheet = lazyChunk(() => import("./HostPromptSheet"));

/** Wait for the person's answer to a prompt the sheet layer shows. */
function ask<T>(make: (resolve: (value: T) => void) => HostPrompt): Promise<T> {
	return new Promise<T>(resolve => useHostUiStore.getState().push(make(resolve)));
}

const EXTERNAL_TOAST_MS = 6000;

/** Registers the page's hooks (host-hooks.ts) and shows the sheet each one asks for. Nothing in the desktop app. */
export function WebHostUi() {
	if (!webRuntime()) return null;
	return <WebHostSheets />;
}

function WebHostSheets() {
	const prompt = useHostUiStore(state => state.queue[0]);
	const shift = useHostUiStore(state => state.shift);
	const presence = useOverlayPresence(prompt !== undefined, "med");
	const held = useRef<HostPrompt | undefined>(undefined);
	if (prompt) held.current = prompt;
	else if (!presence.mounted) held.current = undefined;
	const shown = prompt ?? held.current;
	const open = prompt !== undefined;

	useEffect(
		() =>
			registerWebHostHooks({
				// A link opens on this device at once; the computer, or the Preview here (the page the computer browses,
				// streamed to this device; Orca's mobile link choice, FM51), is one tap away in the toast that follows.
				openExternal: async url => {
					window.open(url, "_blank", "noopener,noreferrer");
					const host = webRuntime()?.host;
					if (!host) return;
					toast({
						variant: "info",
						message: translate("hostUi.link.opened"),
						durationMs: EXTERNAL_TOAST_MS,
						action: {
							label: translate("hostUi.link.onComputer"),
							run: () => void host.openExternalOnComputer(url).catch(() => undefined),
						},
						...(previewUrl(url)
							? {
									secondAction: {
										label: translate("hostUi.link.inPreview"),
										run: () => useUiStore.getState().openPreview(url),
									},
								}
							: {}),
					});
				},
				openPath: (path, tabId, host) =>
					ask(resolve => ({ kind: "openPath", path, ...(tabId ? { tabId } : {}), host, resolve })),
				revealPath: (path, tabId, host) =>
					ask(resolve => ({ kind: "revealPath", path, ...(tabId ? { tabId } : {}), host, resolve })),
				showSaveDialog: (defaultPath, filters, host) =>
					ask<string[] | null>(resolve => ({
						kind: "browse",
						mode: "save",
						...(defaultPath ? { defaultPath } : {}),
						...(filters ? { filters } : {}),
						host,
						resolve,
					})).then(paths => paths?.[0] ?? null),
				showOpenDialog: (filters, options, host) =>
					ask<string[] | null>(resolve => ({
						kind: "browse",
						mode: options?.directory ? "folder" : "file",
						...(options?.title ? { title: options.title } : {}),
						...(filters ? { filters } : {}),
						host,
						resolve,
					})),
				selectProject: host =>
					ask<string[] | null>(resolve => ({ kind: "browse", mode: "folder", host, resolve })).then(
						paths => paths?.[0] ?? null,
					),
				saveImage: (name, mime, base64, host) =>
					ask(resolve => ({ kind: "saveImage", name, mime, base64, host, resolve })),
				openEditor: (content, host) => ask(resolve => ({ kind: "editor", content, host, resolve })),
				openModelsConfig: host => ask(resolve => ({ kind: "models", host, resolve })),
				confirmQuit: () => ask<boolean>(resolve => ({ kind: "quit", resolve })),
				confirmUpdateApply: () => ask<boolean>(resolve => ({ kind: "update", resolve })),
			}),
		[],
	);

	if (!shown) return null;
	// One sheet at a time; `key` gives each prompt fresh state. A settled one stays, closed, for its exit.
	return (
		<Suspense fallback={null}>
			<HostPromptSheet key={queueKey(shown)} onSettled={shift} open={open} prompt={shown} />
		</Suspense>
	);
}

const keys = new WeakMap<HostPrompt, number>();
let nextKey = 1;
function queueKey(prompt: HostPrompt): number {
	let key = keys.get(prompt);
	if (key === undefined) {
		key = nextKey++;
		keys.set(prompt, key);
	}
	return key;
}
