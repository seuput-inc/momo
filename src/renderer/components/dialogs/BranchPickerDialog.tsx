/**
 * Branch picker: lists the current session's user messages (via
 * rpc.getBranchMessages) and branches the session from the chosen entry via
 * rpc.branch(entryId).
 */

import { GitBranch } from "lucide-react";
import { useMemo, useState } from "react";
import { useT } from "../../lib/i18n";
import { branchSessionFromEntry } from "../../lib/messages";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { InlineNotice, OptionRow, SearchField, Spinner } from "../common";
import { PickerBodyState, PickerModal, requireRpc, usePickerNav, useSidecarLoader } from "./picker-shell";

interface BranchEntry {
	entryId: string;
	text: string;
}

export function BranchPickerDialog() {
	const tabRpc = useTabRpc();
	const t = useT();
	const open = useUiStore(state => state.branchPickerOpen);
	const close = useUiStore(state => state.closeBranchPicker);
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const [query, setQuery] = useState("");
	const [branching, setBranching] = useState<string | null>(null);

	const {
		data: entries,
		loading,
		error,
		retry,
	} = useSidecarLoader<BranchEntry[]>({
		open,
		ready: sidecarReady,
		notConnectedMessage: t("modelPicker.notConnected"),
		failMessage: t("branchPicker.loadFailed"),
		onOpen: () => {
			setQuery("");
			setBranching(null);
			nav.setActiveIndex(0);
		},
		load: async () =>
			requireRpc<{ messages?: BranchEntry[] } | undefined>(await tabRpc.getBranchMessages())?.messages ?? [],
	});

	// Newest first — the RPC returns entries in session order.
	const filtered = useMemo(() => {
		const list = entries ?? [];
		const q = query.trim().toLowerCase();
		return [...(q ? list.filter(entry => entry.text.toLowerCase().includes(q)) : list)].reverse();
	}, [entries, query]);

	const select = async (entry: BranchEntry) => {
		if (!sidecarReady || branching !== null) return;
		setBranching(entry.entryId);
		try {
			const result = await branchSessionFromEntry(entry.entryId);
			if (result === "cancelled") {
				toast({ variant: "info", message: t("branchPicker.cancelled") });
				return;
			}
			close();
		} catch (cause) {
			toastError({ title: t("branchPicker.failed"), error: cause });
		} finally {
			setBranching(null);
		}
	};

	const nav = usePickerNav({
		open,
		count: filtered.length,
		focusOnOpen: sidecarReady,
		onSelect: index => {
			const entry = filtered[index];
			if (entry) void select(entry);
		},
	});

	const showOptions = !error && !loading && filtered.length > 0;

	return (
		<PickerModal
			ariaLabel={t("branchPicker.searchLabel")}
			header={
				<SearchField
					{...nav.searchProps(query, setQuery, {
						label: t("branchPicker.searchLabel"),
						placeholder: t("branchPicker.placeholder"),
					})}
				/>
			}
			nav={nav}
			onClose={close}
			open={open}
			showOptions={showOptions}
		>
			<PickerBodyState
				empty={filtered.length === 0}
				emptyTitle={(entries?.length ?? 0) === 0 ? t("branchPicker.empty") : t("branchPicker.noMatch", { query })}
				error={error}
				loading={loading}
				loadingLabel={t("branchPicker.loading")}
				onRetry={retry}
				retryDisabled={!sidecarReady}
				retryDisabledReason={!sidecarReady ? t("modelPicker.notConnected") : undefined}
			>
				{!sidecarReady && <InlineNotice className="px-2" title={t("modelPicker.notConnected")} tone="warning" />}
				{filtered.map((entry, index) => (
					<OptionRow
						{...nav.rowProps(index)}
						disabled={branching !== null || !sidecarReady}
						key={entry.entryId}
						onClick={() => void select(entry)}
						selected={false}
					>
						<GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
						<span className="min-w-0 flex-1 truncate text-sc-md text-(--sc-text)">{entry.text}</span>
						{branching === entry.entryId && <Spinner size="sm" spin />}
					</OptionRow>
				))}
			</PickerBodyState>
		</PickerModal>
	);
}
