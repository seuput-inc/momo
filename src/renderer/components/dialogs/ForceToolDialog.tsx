/**
 * Force-tool dialog (TUI /force parity): pick an active tool the next turn is
 * forced onto, with an optional prompt that rides along.
 */

import { Check, SearchX, Wrench, X } from "lucide-react";
import { type KeyboardEvent, useId, useMemo, useState } from "react";
import type { RpcActiveTool, RpcActiveToolsResult, RpcForceToolState } from "../../../shared/rpc-types";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { listboxTarget } from "../../lib/listbox-nav";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Input, Modal, OptionGroup, OptionRow, SearchField } from "../common";
import {
	DialogFooterActions,
	groupToolsBySource,
	PickerBodyState,
	requireRpc,
	useBusyAction,
	useSidecarLoader,
} from "./picker-shell";

export function ForceToolDialog() {
	const tabRpc = useTabRpc();
	const t = useT();
	const open = useUiStore(state => state.forceToolOpen);
	const close = useUiStore(state => state.closeForceTool);
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const [current, setCurrent] = useState<string | null>(null);
	const [selected, setSelected] = useState<string | null>(null);
	const [promptText, setPromptText] = useState("");
	const [filter, setFilter] = useState("");
	const { busy, run } = useBusyAction();

	const {
		data: loadedTools,
		loading,
		error: loadError,
	} = useSidecarLoader<RpcActiveTool[]>({
		open,
		ready: sidecarReady,
		notConnectedMessage: t("modelPicker.notConnected"),
		failMessage: t("forceTool.loadFailed"),
		onOpen: () => {
			setSelected(null);
			setPromptText("");
			setFilter("");
		},
		load: async () => {
			const [forceRes, toolsRes] = await Promise.all([tabRpc.getForceTool(), tabRpc.getActiveTools()]);
			setCurrent(requireRpc<RpcForceToolState | undefined>(forceRes)?.tool ?? null);
			return requireRpc<RpcActiveToolsResult | undefined>(toolsRes)?.tools ?? [];
		},
	});
	const tools = loadedTools ?? [];

	const groups = useMemo(() => groupToolsBySource(tools, filter), [tools, filter]);
	const filtered = useMemo(() => groups.flatMap(group => group.tools), [groups]);
	const listboxId = useId();
	const selectedIndex = filtered.findIndex(tool => tool.name === selected);

	const onFilterKey = (event: KeyboardEvent<HTMLInputElement>) => {
		if (isImeKeyEvent(event) || (event.key !== "ArrowDown" && event.key !== "ArrowUp")) return;
		const next = listboxTarget(event.key, selectedIndex, filtered.length, { wrap: false });
		const tool = next === null ? undefined : filtered[Math.max(0, next)];
		if (!tool) return;
		event.preventDefault();
		setSelected(tool.name);
		document.getElementById(`${listboxId}-${tool.name}`)?.scrollIntoView?.({ block: "nearest" });
	};

	const apply = () =>
		sidecarReady &&
		selected &&
		run(t("cmd.force"), async () => {
			const tool =
				requireRpc<RpcForceToolState | undefined>(await tabRpc.setForceTool({ tool: selected }))?.tool ?? selected;
			setCurrent(tool);
			toast({ variant: "success", message: t("forceTool.forced", { tool }) });
			const message = promptText.trim();
			close();
			if (message) {
				const promptResponse = await tabRpc.prompt(message);
				if (!promptResponse.success) toastError({ title: t("cmd.force"), error: promptResponse });
			}
		});

	const clear = () =>
		sidecarReady &&
		run(t("cmd.force"), async () => {
			requireRpc(await tabRpc.setForceTool({ clear: true }));
			setCurrent(null);
			toast({ variant: "success", message: t("forceTool.cleared") });
		});

	const notConnectedReason = !sidecarReady ? t("modelPicker.notConnected") : undefined;

	return (
		<Modal
			footer={
				<DialogFooterActions
					leading={
						<div className="me-auto flex min-w-0 items-center gap-2 text-sc-md" data-force-tool-current>
							<Wrench aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
							{current ? (
								<span className="truncate font-medium text-(--sc-text)">{current}</span>
							) : (
								<span className="text-(--sc-text-muted)">{t("forceTool.none")}</span>
							)}
							{current && (
								<Button
									disabled={busy || !sidecarReady}
									disabledReason={notConnectedReason}
									icon={<X />}
									onClick={() => void clear()}
									size="sm"
									variant="ghost"
								>
									{t("forceTool.clear")}
								</Button>
							)}
						</div>
					}
					onCancel={close}
					submitLabel={t("forceTool.apply")}
					submitProps={{
						disabled: !selected || busy || !sidecarReady,
						disabledReason: notConnectedReason,
						loading: busy,
						onClick: () => void apply(),
					}}
				/>
			}
			onClose={close}
			open={open}
			size="picker"
			title={t("forceTool.title")}
		>
			<div className="flex min-h-0 flex-1 flex-col gap-3">
				<SearchField
					autoFocus
					label={t("forceTool.filterPlaceholder")}
					listbox={{
						id: listboxId,
						activeId: selectedIndex === -1 ? undefined : `${listboxId}-${filtered[selectedIndex]?.name}`,
					}}
					onKeyDown={onFilterKey}
					onValueChange={setFilter}
					placeholder={t("forceTool.filterPlaceholder")}
					value={filter}
				/>
				<div
					aria-label={t("forceTool.title")}
					className="min-h-32 max-h-[36dvh] flex-1 overflow-y-auto rounded-(--sc-radius-md) p-1"
					id={listboxId}
					role={!loading && !loadError && filtered.length > 0 ? "listbox" : undefined}
				>
					<PickerBodyState
						empty={filtered.length === 0}
						emptyIcon={tools.length === 0 ? <Wrench /> : <SearchX />}
						emptyTitle={tools.length === 0 ? t("forceTool.empty") : t("activeTools.noMatch")}
						error={loadError}
						loading={loading}
						loadingLabel={t("modelPicker.loading")}
					>
						{groups.map(group => (
							<OptionGroup
								count={group.tools.length}
								key={group.source}
								label={t(`activeTools.source.${group.source}`)}
							>
								{group.tools.map(tool => (
									<OptionRow
										active={selected === tool.name}
										className="items-start"
										id={`${listboxId}-${tool.name}`}
										key={tool.name}
										onClick={() => setSelected(tool.name)}
									>
										<span className="min-w-0 flex-1">
											<span className="block truncate font-mono text-sc-md text-(--sc-text)">
												{tool.name}
											</span>
											{tool.description && (
												<span className="block text-sc-sm break-words text-(--sc-text-muted)">
													{tool.description}
												</span>
											)}
										</span>
										{tool.name === current && (
											<>
												<Check
													aria-hidden
													className="mt-0.5 size-(--sc-icon-sm) shrink-0 text-(--sc-text-secondary)"
												/>
												<span className="sr-only">{t("tabSwitcher.current")}</span>
											</>
										)}
									</OptionRow>
								))}
							</OptionGroup>
						))}
					</PickerBodyState>
				</div>
				<Input
					aria-label={t("forceTool.promptPlaceholder")}
					onChange={event => setPromptText(event.target.value)}
					placeholder={t("forceTool.promptPlaceholder")}
					value={promptText}
				/>
			</div>
		</Modal>
	);
}
