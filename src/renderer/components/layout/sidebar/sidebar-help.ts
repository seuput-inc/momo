/**
 * The Help menu's items (the left side's Help: the rail's foot where the list docks, the list's footer in a phone's
 * drawer), one builder for both.
 */
import {
	Compass,
	Download,
	Info,
	Keyboard,
	MessageSquareWarning,
	Search,
	SlidersHorizontal,
	Sparkles,
} from "lucide-react";
import { useT } from "../../../lib/i18n";
import { actionKbd } from "../../../lib/keymap";
import { useUiStore } from "../../../stores/ui";
import { startInstall, useInstallOffered } from "../../../web/install-ui";
import type { ContextMenuItem } from "../../common";
import { openSidebarCustomize } from "./sidebar-customize";

export function useHelpItems(): ContextMenuItem[] {
	const t = useT();
	const keymapOverrides = useUiStore(s => s.keymapOverrides);
	const installOffered = useInstallOffered();
	return [
		...(installOffered
			? [{ id: "help-install", label: t("web.install.menu"), icon: Download, onSelect: startInstall }]
			: []),
		{
			id: "help-shortcuts",
			label: t("help.shortcuts"),
			icon: Keyboard,
			shortcut: actionKbd("hotkeys", keymapOverrides),
			onSelect: () => useUiStore.getState().openSettings("keyboard"),
		},
		{
			id: "help-palette",
			label: t("help.palette"),
			icon: Search,
			shortcut: actionKbd("palette", keymapOverrides),
			onSelect: () => useUiStore.getState().openCommandPalette(),
		},
		{
			id: "help-features",
			label: t("help.features"),
			icon: Compass,
			separatorBefore: true,
			onSelect: () => useUiStore.getState().openCapabilities(),
		},
		{
			id: "help-whats-new",
			label: t("help.whatsNew"),
			icon: Sparkles,
			onSelect: () => useUiStore.getState().openChangelog(),
		},
		{
			id: "help-feedback",
			label: t("help.feedback"),
			icon: MessageSquareWarning,
			separatorBefore: true,
			onSelect: () => useUiStore.getState().openFeedback(),
		},
		{
			id: "help-about",
			label: t("help.about"),
			icon: Info,
			onSelect: () => useUiStore.getState().openSettings("updates"),
		},
	];
}

export function useCustomizeSidebarItem(): ContextMenuItem {
	const t = useT();
	return {
		id: "customize-sidebar",
		label: t("help.customizeSidebar"),
		icon: SlidersHorizontal,
		separatorBefore: true,
		onSelect: openSidebarCustomize,
	};
}
