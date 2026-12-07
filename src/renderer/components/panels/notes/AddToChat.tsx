/** "Add to chat": quote a selected passage (`> ` lines, unsent) after the picked session's draft. */
import { Quote } from "lucide-react";
import { type ReactNode, useState } from "react";
import { handToComposer } from "../../../lib/composer-handoff";
import { useT } from "../../../lib/i18n";
import { toast } from "../../../stores/toast";
import { ContextMenu, MenuButton, type SelectionAction } from "../../common";
import { useComposerTargetItems } from "./composer-targets";

export function formatQuote(text: string): string {
	return `${text
		.trim()
		.split(/\r?\n/)
		.map(line => (line.trim() ? `> ${line}` : ">"))
		.join("\n")}\n\n`;
}

function useQuoteItems(tabId: string | null, read: () => string) {
	const t = useT();
	return useComposerTargetItems(tabId, target => {
		const text = read();
		if (text.trim())
			void handToComposer(target, { text: formatQuote(text), mode: "append" }).catch(() =>
				toast({ variant: "error", message: t("composerTarget.failed") }),
			);
	});
}

function QuoteTargetsMenu(props: { tabId: string | null; text: string; x: number; y: number; onClose: () => void }) {
	const t = useT();
	const items = useQuoteItems(props.tabId, () => props.text);
	return (
		<ContextMenu ariaLabel={t("addToChat.label")} items={items} onClose={props.onClose} x={props.x} y={props.y} />
	);
}

export function useAddToChat(tabId: string | null): { action: SelectionAction; menu: ReactNode } {
	const t = useT();
	const [open, setOpen] = useState<{ text: string; x: number; y: number } | null>(null);
	return {
		action: {
			id: "add-to-chat",
			label: t("addToChat.label"),
			icon: <Quote />,
			run: (text, button) => setOpen({ text, x: button.left, y: button.bottom + 4 }),
		},
		menu: open ? <QuoteTargetsMenu onClose={() => setOpen(null)} tabId={tabId} {...open} /> : null,
	};
}

export function AddToChatButton({
	tabId,
	read,
	disabled,
}: {
	tabId: string | null;
	read: () => string;
	disabled?: boolean;
}) {
	const t = useT();
	const items = useQuoteItems(tabId, read);
	return (
		<MenuButton
			disabled={disabled}
			icon={<Quote />}
			items={items}
			keepFocus
			label={t("addToChat.selection")}
			size="sm"
		/>
	);
}
