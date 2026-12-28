import { History } from "lucide-react";
import type { KeyboardEvent } from "react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { useBotFolderName } from "../../../lib/bot-folder-name";
import { cx, escapeRegExp, formatTimeAgo, shortenPath } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { chordFromEvent } from "../../../lib/keymap";
import { listboxTarget } from "../../../lib/listbox-nav";
import { useTabRpc } from "../../../lib/tab-rpc";
import type { InputHistoryEntry } from "../../../stores/input-history";
import { useInputHistoryStore } from "../../../stores/input-history";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { toastError } from "../../../stores/toast";
import { Kbd, OptionRow, Spinner, Tabs } from "../../common";
import { useMenuRoom } from "./use-menu-room";

/**
 * Ctrl+R history search overlay (GUI counterpart of the TUI
 * HistorySearchComponent): token-AND fuzzy filter over sent prompts,
 * ↑↓ navigate, Enter inserts into the composer, Esc closes.
 */

const MAX_RESULTS = 50;

interface HistorySearchOverlayProps {
	cwd: string;
	onSelect: (prompt: string) => void;
	onClose: () => void;
	/** Already closed, playing its exit (the host keeps it mounted for that): it ignores the pointer and the keys. */
	closing?: boolean;
}

/** Wrap fuzzy-match tokens in <mark>, mirroring the TUI's token highlighting. */
function HighlightedPrompt({ text, tokens }: { text: string; tokens: string[] }) {
	if (tokens.length === 0) return <>{text}</>;
	const pattern = new RegExp(`(${tokens.map(escapeRegExp).join("|")})`, "gi");
	const parts = text.split(pattern);
	return (
		<>
			{parts.map((part, index) =>
				index % 2 === 1 ? (
					<mark key={index} className="bg-transparent font-medium text-(--sc-accent)">
						{part}
					</mark>
				) : (
					part
				),
			)}
		</>
	);
}

export function HistorySearchOverlay({ cwd, onSelect, onClose, closing = false }: HistorySearchOverlayProps) {
	const t = useT();
	const entries = useInputHistoryStore(s => s.entries);
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const device = useTabsStore(state => state.tabs.find(tab => tab.id === (tabId ?? state.activeTabId))?.device);
	const botFolderName = useBotFolderName();
	const workspace = botFolderName(cwd, device) ?? shortenPath(cwd);
	const [results, setResults] = useState<InputHistoryEntry[]>([]);
	const [loading, setLoading] = useState(true);
	const [query, setQuery] = useState("");
	const [allWorkspaces, setAllWorkspaces] = useState(false);
	const [index, setIndex] = useState(0);
	const overlayRef = useRef<HTMLDivElement>(null);
	useMenuRoom(overlayRef);
	const inputRef = useRef<HTMLInputElement>(null);
	const listRef = useRef<HTMLDivElement>(null);
	const listId = useId();

	const tokens = useMemo(() => query.toLowerCase().split(/\s+/).filter(Boolean), [query]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a submission in another pane refreshes stock search results.
	useEffect(() => {
		let current = true;
		setLoading(true);
		void useInputHistoryStore
			.getState()
			.search(query, MAX_RESULTS, allWorkspaces ? undefined : cwd, rpc, device)
			.then(rows => {
				if (current) setResults(rows);
			})
			.catch(error => {
				if (current) {
					setResults([]);
					toastError({ title: t("palette.failed"), error });
				}
			})
			.finally(() => {
				if (current) setLoading(false);
			});
		return () => {
			current = false;
		};
	}, [entries, query, allWorkspaces, cwd, rpc, device, t]);
	const selected = Math.min(index, Math.max(0, results.length - 1));
	const folders = results.map(entry =>
		entry.cwd ? (botFolderName(entry.cwd, entry.device) ?? shortenPath(entry.cwd)) : t("input.history.legacy"),
	);

	useEffect(() => {
		listRef.current?.querySelector(`[data-index="${selected}"]`)?.scrollIntoView({ block: "nearest" });
	}, [selected]);

	// This surface lives above the composer rather than inside Modal. Give it the
	// same dismissal guarantees: outside click closes it, and Escape is consumed
	// during capture so the app-level Escape handler cannot abort a running turn.
	useEffect(() => {
		if (closing) return;
		const onPointerDown = (event: PointerEvent) => {
			if (overlayRef.current?.contains(event.target as Node)) return;
			onClose();
		};
		const onKeyDown = (event: globalThis.KeyboardEvent) => {
			if (isImeKeyEvent(event) || event.key !== "Escape") return;
			event.preventDefault();
			event.stopImmediatePropagation();
			onClose();
		};
		document.addEventListener("pointerdown", onPointerDown);
		document.addEventListener("keydown", onKeyDown, true);
		return () => {
			document.removeEventListener("pointerdown", onPointerDown);
			document.removeEventListener("keydown", onKeyDown, true);
		};
	}, [onClose, closing]);

	const pick = (entry: InputHistoryEntry | undefined) => {
		if (entry) onSelect(entry.prompt);
	};

	const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		if (isImeKeyEvent(event)) return;
		if (event.key === "Enter") {
			event.preventDefault();
			pick(results[selected]);
			return;
		}
		// ⌃R toggles the overlay from its own field too, as it does from the composer's.
		if (event.key === "Escape" || chordFromEvent(event) === "⌃R") {
			event.preventDefault();
			onClose();
			return;
		}
		// ↑/↓ (wrapping), Home/End and PageUp/PageDown: the completion menu's keys (listbox-nav.ts).
		const target = listboxTarget(event.key, selected, results.length);
		if (target !== null) {
			event.preventDefault();
			setIndex(target);
		}
	};

	return (
		<div
			ref={overlayRef}
			className={cx(
				"omp-composer-menu absolute right-0 bottom-full left-0 z-(--sc-z-popover) mb-2 flex flex-col overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) shadow-(--sc-shadow-md) [--sc-pop-origin:bottom_center]",
				closing ? "omp-pop-out" : "omp-pop-in",
			)}
			inert={closing}
			role={closing ? "presentation" : "dialog"}
			aria-label={t("input.history.title")}
			aria-modal="false"
		>
			<div className="flex items-center gap-2 border-b border-(--sc-line) px-3 py-2">
				<History aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				<input
					ref={inputRef}
					autoFocus
					aria-activedescendant={results.length > 0 ? `${listId}-option-${selected}` : undefined}
					aria-controls={listId}
					role="combobox"
					aria-expanded
					aria-autocomplete="list"
					aria-label={t("input.history.placeholder")}
					onKeyDown={handleKeyDown}
					value={query}
					onChange={event => {
						setQuery(event.target.value);
						setIndex(0);
					}}
					placeholder={t("input.history.placeholder")}
					className="min-w-0 flex-1 bg-transparent text-sc-md text-(--sc-text) outline-none placeholder:text-(--sc-text-subtle) focus-visible:outline-none"
				/>
				<Tabs
					activeId={allWorkspaces ? "all" : "workspace"}
					ariaLabel={t("input.history.scope")}
					compact
					onChange={id => {
						setAllWorkspaces(id === "all");
						setIndex(0);
					}}
					tabs={[
						{ id: "workspace", label: t("input.history.workspace") },
						{ id: "all", label: t("input.history.all") },
					]}
					variant="segmented"
				/>
			</div>
			<div
				className="truncate border-b border-(--sc-line) px-3 py-1.5 text-sc-xs text-(--sc-text-muted)"
				title={workspace}
			>
				{allWorkspaces ? t("input.history.includesLegacy") : workspace}
			</div>

			<div
				id={listId}
				ref={listRef}
				className="min-h-0 max-h-64 overflow-y-auto p-1"
				role="listbox"
				aria-label={t("input.history.title")}
				aria-busy={loading}
			>
				{results.length === 0 ? (
					loading ? (
						<Spinner className="px-3 py-2.5" label={t("common.loading")} size="sm" />
					) : (
						<div className="px-3 py-2.5 text-sc-sm text-(--sc-text-muted)">
							{tokens.length > 0 ? t("input.history.empty") : t("input.history.none")}
						</div>
					)
				) : (
					results.map((entry, rowIndex) => (
						<OptionRow
							pointerMoves
							active={rowIndex === selected}
							className="items-baseline gap-3 rounded-(--sc-radius-sm)"
							data-index={rowIndex}
							id={`${listId}-option-${rowIndex}`}
							key={`${entry.ts}-${rowIndex}`}
							onClick={() => pick(entry)}
							onMouseDown={event => event.preventDefault()}
							onMouseEnter={() => setIndex(rowIndex)}
							size="sm"
							title={folders[rowIndex]}
						>
							<span
								className={cx(
									"min-w-0 flex-1 truncate text-sc-md",
									rowIndex === selected ? "text-(--sc-text)" : "text-(--sc-text-secondary)",
								)}
							>
								<HighlightedPrompt text={entry.prompt.replace(/\s+/g, " ").trim()} tokens={tokens} />
								{allWorkspaces && (
									<span className="block truncate font-mono text-sc-xs text-(--sc-text-muted)">
										{folders[rowIndex]}
									</span>
								)}
							</span>
							{entry.ts > 0 && (
								<span className="shrink-0 text-sc-xs tabular-nums text-(--sc-text-muted)">
									{formatTimeAgo(entry.ts)}
								</span>
							)}
						</OptionRow>
					))
				)}
			</div>

			<div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-(--sc-line) px-3 py-1.5 text-sc-xs text-(--sc-text-muted)">
				<span className="flex items-center gap-1.5">
					<Kbd shortcut="↑" />
					<Kbd shortcut="↓" />
					{t("palette.hintMove")}
				</span>
				<span className="flex items-center gap-1.5">
					<Kbd shortcut="↵" />
					{t("input.history.hintInsert")}
				</span>
				<span className="ml-auto flex items-center gap-1.5">
					<Kbd shortcut="⎋" />
					{t("palette.hintClose")}
				</span>
			</div>
		</div>
	);
}
