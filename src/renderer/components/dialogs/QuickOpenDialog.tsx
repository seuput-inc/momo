/**
 * ⌘P quick open: the focused tab's workspace files (main's bounded `fs.list`
 * walk), ranked by file name as the user types; Enter or a click opens the
 * file in the side panel's Files viewer.
 */

import { FileText } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { FsTreeEntry } from "../../../shared/ipc-types";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { rankQuickOpen } from "../../lib/quick-open";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { EmptyState, OptionRow, SearchField } from "../common";
import { PickerBodyState, PickerModal, usePickerNav } from "./picker-shell";

const LIST_DEPTH = 12;
const LIST_MAX_FILES = 5000;
const VISIBLE_ROWS = 60;

function collectFiles(entries: FsTreeEntry[], out: string[]): void {
	for (const entry of entries) {
		if (entry.kind === "file") out.push(entry.path);
		else if (entry.children) collectFiles(entry.children, out);
	}
}

type Listing =
	| { state: "loading" }
	| { state: "failed"; failure: InlineFailure }
	| { state: "ready"; paths: string[]; truncated: boolean }
	| { state: "no-folder" };

export function QuickOpenDialog() {
	const t = useT();
	const open = useUiStore(s => s.quickOpenOpen);
	const close = useUiStore(s => s.closeQuickOpen);
	const tab = useTabsStore(s => s.tabs.find(c => c.id === s.activeTabId));
	const tabId = tab?.id;
	const isChat = tab?.kind === "chat";
	const [query, setQuery] = useState("");
	const [listing, setListing] = useState<Listing>({ state: "loading" });
	const [attempt, setAttempt] = useState(0);

	const matches = useMemo(
		() => (listing.state === "ready" ? rankQuickOpen(listing.paths, query, VISIBLE_ROWS) : []),
		[listing, query],
	);
	const pick = (path: string) => {
		close();
		useUiStore.getState().openFilePreview(path);
	};
	const nav = usePickerNav({ open, count: matches.length, onSelect: i => matches[i] && pick(matches[i]) });

	// Reset on close so the reopened field never flashes or appends to the prior query.
	// biome-ignore lint/correctness/useExhaustiveDependencies: the retry button's bump re-lists.
	useEffect(() => {
		if (!open) {
			setQuery("");
			nav.setActiveIndex(0);
			return;
		}
		if (isChat || !tabId) return setListing({ state: "no-folder" });
		setListing({ state: "loading" });
		let cancelled = false;
		window.omp.fs
			.list(undefined, LIST_DEPTH, LIST_MAX_FILES, tabId)
			.then(res => {
				if (cancelled) return;
				if (!res.ok) return setListing({ state: "failed", failure: inlineFailure(res, t("quickOpen.failed")) });
				const paths: string[] = [];
				collectFiles(res.entries, paths);
				setListing({ state: "ready", paths, truncated: res.truncated });
			})
			.catch(
				cause =>
					!cancelled && setListing({ state: "failed", failure: inlineFailure(cause, t("quickOpen.failed")) }),
			);
		return () => {
			cancelled = true;
		};
	}, [open, tabId, isChat, attempt]);

	const showOptions = listing.state === "ready" && matches.length > 0;

	return (
		<PickerModal
			ariaLabel={t("quickOpen.title")}
			footer={
				listing.state === "ready" &&
				listing.truncated && (
					<p className="border-t border-(--sc-line) px-4 py-2 text-sc-md text-(--sc-text-muted)">
						{t("quickOpen.truncated", { count: listing.paths.length })}
					</p>
				)
			}
			header={
				<SearchField
					{...nav.searchProps(query, setQuery, {
						label: t("quickOpen.title"),
						placeholder: t("quickOpen.placeholder"),
						resetOnChange: true,
						showActive: showOptions,
					})}
				/>
			}
			nav={nav}
			onClose={close}
			open={open}
			showOptions={showOptions}
			wrapperAttr={{ "data-quick-open": "" }}
		>
			{listing.state === "no-folder" ? (
				<EmptyState size="sm" title={t("quickOpen.noFolder")} />
			) : (
				<PickerBodyState
					empty={listing.state === "ready" && matches.length === 0}
					emptyTitle={
						listing.state === "ready" && listing.paths.length === 0
							? t("quickOpen.empty")
							: t("quickOpen.noMatch", { query })
					}
					error={listing.state === "failed" ? listing.failure : null}
					loading={listing.state === "loading"}
					loadingLabel={t("quickOpen.loading")}
					onRetry={() => setAttempt(c => c + 1)}
				>
					{matches.map((path, index) => {
						const slash = path.lastIndexOf("/");
						return (
							<OptionRow
								{...nav.rowProps(index)}
								data-path={path}
								key={path}
								onClick={() => pick(path)}
								size="sm"
							>
								<FileText aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
								<span className="min-w-0 shrink-0 truncate text-sc-md font-medium text-(--sc-text)">
									{path.slice(slash + 1)}
								</span>
								{slash > 0 && (
									<span className="min-w-0 flex-1 truncate text-sc-xs text-(--sc-text-muted)">
										{path.slice(0, slash)}
									</span>
								)}
							</OptionRow>
						);
					})}
				</PickerBodyState>
			)}
		</PickerModal>
	);
}
