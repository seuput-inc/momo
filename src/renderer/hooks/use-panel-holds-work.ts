import { useUiStore } from "../stores/ui";
import { useShellMode } from "./use-shell-mode";

/**
 * One fact, one place (#48, #71): while the side panel shows (never on a phone, whose panel is a sheet) the session's
 * work is listed there, so nothing about it is drawn around the composer: no work rail, no island row, no todo peek
 * and no line per child at work.
 */
export function usePanelHoldsWork(): boolean {
	const panelShown = useUiStore(state => state.panelVisible);
	const phone = useShellMode() === "phone";
	return panelShown && !phone;
}
