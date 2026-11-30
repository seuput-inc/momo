/**
 * The transcript's rows, as a picture viewer opened over it needs them (Orca's gallery checks the messages it shows
 * are still there, `NativeChatImageGallery.tsx`): a row a rewind or a resend removed takes its pictures out of an open
 * gallery. Rows the virtualizer only scrolled away are still rows. ChatStream provides it; elsewhere there is none.
 */
import { createContext } from "react";

export interface GalleryRows {
	/** Whether the row with this key is still in the transcript. */
	has: (key: string) => boolean;
	/** Changes whenever the rows do. */
	version: () => number;
	subscribe: (listener: () => void) => () => void;
}

export const GalleryRowsContext = createContext<GalleryRows | null>(null);

/** A source the transcript writes its row keys to. */
export function createGalleryRows(): GalleryRows & { set: (keys: readonly string[]) => void } {
	let keys = new Set<string>();
	let version = 0;
	const listeners = new Set<() => void>();
	return {
		has: key => keys.has(key),
		version: () => version,
		subscribe: listener => {
			listeners.add(listener);
			return () => listeners.delete(listener);
		},
		set: next => {
			keys = new Set(next);
			version++;
			for (const listener of listeners) listener();
		},
	};
}
