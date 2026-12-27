/**
 * AppShell warms mention and paste helpers on idle. The menu views wait for intent on the field or a real
 * menu opening. The field, its keyboard actions and its live region are always ready.
 */
import { useViewChunk, viewChunk } from "../../chat/view-chunk";

const helpers = viewChunk(() => import("./composer-menu-helpers"));
const menus = viewChunk(() => import("./composer-menu-views"));
export const composerExtras = helpers.current;

export function useComposerMenuViews(wanted: boolean) {
	return useViewChunk(menus, wanted);
}

export async function preloadComposerExtras(): Promise<void> {
	await helpers.preload().catch(() => {});
}

export async function preloadComposerMenuViews(): Promise<void> {
	await menus.preload().catch(() => {});
}
