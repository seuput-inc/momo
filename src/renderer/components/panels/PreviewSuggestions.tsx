/** Address suggestions under the Preview's address field: combobox over a listbox of matching visited sites. */
import { History } from "lucide-react";
import { type KeyboardEvent, useEffect, useId, useRef, useState } from "react";
import type { PreviewHistoryEntry } from "../../../shared/preview";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { OptionRow } from "../common";

const SUGGESTIONS = 6;
const ASK_AFTER_MS = 80;

export interface AddressSuggestions {
	entries: PreviewHistoryEntry[];
	active: number;
	listId: string;
	fieldProps: {
		role: "combobox";
		"aria-expanded": boolean;
		"aria-controls": string;
		"aria-autocomplete": "list";
		"aria-activedescendant"?: string;
	};
	onKeyDown: (event: KeyboardEvent<HTMLInputElement>) => boolean;
	close: () => void;
	setActive: (index: number) => void;
}

export function useAddressSuggestions(text: string, typing: boolean, open: (url: string) => void): AddressSuggestions {
	const [{ entries, active }, setState] = useState<{ entries: PreviewHistoryEntry[]; active: number }>({
		entries: [],
		active: -1,
	});
	const listId = useId();
	const asked = useRef(0);

	useEffect(() => {
		const ask = ++asked.current;
		if (!typing || !text.trim()) return setState({ entries: [], active: -1 });
		const timer = setTimeout(() => {
			window.omp.preview.history({ action: "list", query: text, limit: SUGGESTIONS }).then(
				found => ask === asked.current && setState({ entries: found, active: -1 }),
				() => undefined,
			);
		}, ASK_AFTER_MS);
		return () => clearTimeout(timer);
	}, [text, typing]);

	const close = () => {
		asked.current += 1;
		setState({ entries: [], active: -1 });
	};
	const shown = entries.length > 0;

	return {
		entries,
		active,
		listId,
		fieldProps: {
			role: "combobox",
			"aria-expanded": shown,
			"aria-controls": listId,
			"aria-autocomplete": "list",
			...(shown && active >= 0 ? { "aria-activedescendant": `${listId}-${active}` } : {}),
		},
		onKeyDown: event => {
			if (!shown || isImeKeyEvent(event.nativeEvent)) return false;
			if (event.key === "ArrowDown" || event.key === "ArrowUp") {
				event.preventDefault();
				const step = event.key === "ArrowDown" ? 1 : -1;
				setState(s => {
					const next = s.active + step;
					return { ...s, active: next < -1 ? s.entries.length - 1 : next >= s.entries.length ? -1 : next };
				});
				return true;
			}
			if (event.key === "Escape") {
				event.preventDefault();
				event.stopPropagation();
				close();
				return true;
			}
			if (event.key === "Enter" && active >= 0) {
				event.preventDefault();
				const entry = entries[active];
				close();
				if (entry) open(entry.url);
				return true;
			}
			return false;
		},
		close,
		setActive: index => setState(s => ({ ...s, active: index })),
	};
}

export function PreviewSuggestions({
	suggestions,
	onOpen,
}: {
	suggestions: AddressSuggestions;
	onOpen: (url: string) => void;
}) {
	const t = useT();
	const { entries, active, listId } = suggestions;
	if (entries.length === 0) return null;
	return (
		<div
			aria-label={t("panel.preview.suggestions")}
			className="shrink-0 border-b border-(--sc-line) p-1"
			data-preview-suggestions
			id={listId}
			role="listbox"
		>
			{entries.map((entry, index) => (
				<OptionRow
					active={index === active}
					id={`${listId}-${index}`}
					key={entry.url}
					onClick={() => {
						suggestions.close();
						onOpen(entry.url);
					}}
					onMouseDown={e => e.preventDefault()}
					onMouseEnter={() => suggestions.setActive(index)}
					pointerMoves
					size="sm"
				>
					<History aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
					<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text)">{entry.title || entry.url}</span>
					<span className="min-w-0 max-w-[50%] shrink truncate text-sc-xs text-(--sc-text-muted)">
						{entry.url}
					</span>
				</OptionRow>
			))}
		</div>
	);
}
