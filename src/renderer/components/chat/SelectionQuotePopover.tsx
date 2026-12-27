/**
 * Lightweight selection-to-quote popover over the chat transcript (Orca's
 * `selection-quotes/NativeChatSelectionQuote.tsx` + `SelectionAddToChatPopover.tsx`, MIT).
 *
 * Loaded lazily by `ChatStream` (zero eager first-screen bytes):
 * - Ignores selections anchored inside non-prose chrome (buttons, message actions,
 *   figure headers, tool/thinking disclosure rows).
 * - Quotes into the current composer or a new chat without sending the draft.
 */

import { MessageSquarePlus, Quote } from "lucide-react";
import { type RefObject, useState } from "react";
import { type ComposerTarget, handToComposer } from "../../lib/composer-handoff";
import { useT } from "../../lib/i18n";
import { useIsBotTab } from "../../stores/bots";
import { toast } from "../../stores/toast";
import { ContextMenu, type SelectionAction, SelectionActions, useCopySelectionAction } from "../common";
import { selectionWithin } from "../common/SelectionActions";
import { useComposerTargetItems } from "../panels/notes/composer-targets";

const NON_QUOTABLE_CHROME_SELECTOR = [
	"button",
	"input",
	"textarea",
	"[data-selection-actions]",
	"[data-figure-header]",
	".omp-message-actions",
	".omp-tool-header",
	".omp-thinking-header",
	".omp-execution-group-header",
].join(", ");

/** Format selected transcript text as a Markdown blockquote with a trailing blank line for reply typing. */
export function formatSelectionQuote(text: string): string {
	const trimmed = text.trim();
	if (!trimmed) return "";
	const lines = trimmed.split(/\r?\n/);
	return `${lines.map(line => (line.trim() ? `> ${line}` : ">")).join("\n")}\n\n`;
}

/** Whether a selection endpoint lies strictly inside UI chrome rather than quotable chat content. */
export function isNonQuotableSelectionNode(node: Node | null, root: HTMLElement): boolean {
	if (!node) return true;
	const element = node.nodeType === 1 ? (node as Element) : node.parentElement;
	if (!element) return true;
	const chrome = element.closest(NON_QUOTABLE_CHROME_SELECTOR);
	return chrome !== null && root.contains(chrome);
}

/** Accept a transcript selection only when it sits inside `root` and is not UI button/header chrome. */
export function readQuotableTranscriptSelection(root: HTMLElement): { text: string; range: Range } | null {
	const found = selectionWithin(root);
	if (!found) return null;
	if (
		isNonQuotableSelectionNode(found.range.startContainer, root) &&
		isNonQuotableSelectionNode(found.range.endContainer, root)
	) {
		return null;
	}
	return found;
}

function OtherSessionsMenu({
	tabId,
	text,
	x,
	y,
	onClose,
}: {
	tabId: string | null;
	text: string;
	x: number;
	y: number;
	onClose: () => void;
}) {
	const t = useT();
	const items = useComposerTargetItems(tabId, target => {
		const quote = formatSelectionQuote(text);
		if (!quote) return;
		void handToComposer(target, { text: quote, mode: "append" }).catch(() =>
			toast({ variant: "error", message: t("composerTarget.failed") }),
		);
	});
	return <ContextMenu ariaLabel={t("addToChat.selection")} items={items} onClose={onClose} x={x} y={y} />;
}

export default function SelectionQuotePopover({
	rootRef,
	tabId,
}: {
	rootRef: RefObject<HTMLElement | null>;
	tabId: string | null;
}) {
	const t = useT();
	const copy = useCopySelectionAction();
	const botChat = useIsBotTab(tabId);
	const [menuState, setMenuState] = useState<{ text: string; x: number; y: number } | null>(null);

	const quoteTo = async (target: ComposerTarget, text: string) => {
		const quote = formatSelectionQuote(text);
		if (!quote) return;
		window.getSelection()?.removeAllRanges();
		if (!(await handToComposer(target, { text: quote, mode: "append" }).catch(() => false))) {
			toast({ variant: "error", message: t("composerTarget.failed") });
		}
	};

	const actions: SelectionAction[] = [
		{
			id: "quote-to-chat",
			label: t("selectionActions.quote"),
			icon: <Quote />,
			run: (text, button) => {
				if (tabId) void quoteTo({ tabId }, text);
				else setMenuState({ text, x: button.left, y: button.bottom + 4 });
			},
		},
		copy,
	];
	if (tabId && !botChat) {
		actions.push({
			id: "quote-new-chat",
			label: t("sidebar.newChat"),
			icon: <MessageSquarePlus />,
			run: text => void quoteTo({ newSessionFrom: tabId }, text),
		});
	}

	return (
		<>
			<SelectionActions accept={readQuotableTranscriptSelection} actions={actions} rootRef={rootRef} />
			{menuState ? (
				<OtherSessionsMenu
					onClose={() => setMenuState(null)}
					tabId={tabId}
					text={menuState.text}
					x={menuState.x}
					y={menuState.y}
				/>
			) : null}
		</>
	);
}
