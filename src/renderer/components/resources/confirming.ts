/**
 * A confirm opened from inside the Resources popover: the kit's dialogs sit under popovers (`--sc-z-dialog` 50,
 * `--sc-z-popover` 60), so while one is open the popover hides (kept mounted, so the confirm and its action carry on)
 * and ignores outside clicks; it shows again once the confirm closes.
 */
import { createContext, useContext, useEffect } from "react";

export const ConfirmingContext = createContext<(confirming: boolean) => void>(() => {});

/** Tells the popover whether this pane's confirm is open. */
export function useConfirming(open: boolean): void {
	const setConfirming = useContext(ConfirmingContext);
	useEffect(() => {
		setConfirming(open);
		return () => setConfirming(false);
	}, [open, setConfirming]);
}
