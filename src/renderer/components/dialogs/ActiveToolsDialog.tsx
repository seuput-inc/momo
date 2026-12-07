import { SearchX } from "lucide-react";
import { useMemo, useState } from "react";
import type { RpcActiveTool, RpcActiveToolsResult } from "../../../shared/rpc-types";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { useUiStore } from "../../stores/ui";
import { AsyncSection, EmptyState, Modal, SearchField, SectionLabel } from "../common";
import { groupToolsBySource, requireRpc, useSidecarLoader } from "./picker-shell";

/** Native /tools: active agent tools grouped by provenance with search filter. */
export function ActiveToolsDialog() {
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const open = useUiStore(state => state.activeToolsOpen);
	const close = useUiStore(state => state.closeActiveTools);
	const [query, setQuery] = useState("");

	const {
		data: loadedTools,
		setData: setTools,
		loading,
		error,
		retry,
	} = useSidecarLoader<RpcActiveTool[]>({
		open,
		ready: sidecarReady,
		notConnectedMessage: t("common.notConnected"),
		failMessage: t("activeTools.error"),
		onOpen: () => {
			setTools([]);
			setQuery("");
		},
		load: async () => requireRpc<RpcActiveToolsResult>(await tabRpc.getActiveTools()).tools,
	});
	const tools = loadedTools ?? [];
	const groups = useMemo(() => groupToolsBySource(tools, query), [tools, query]);

	return (
		<Modal onClose={close} open={open} size="lg" title={t("activeTools.title")}>
			<div className="space-y-3">
				<SearchField
					autoFocus
					label={t("activeTools.search")}
					onValueChange={setQuery}
					placeholder={t("activeTools.search")}
					value={query}
				/>
				<AsyncSection
					className="py-8"
					empty={tools.length === 0}
					emptyLabel={t("activeTools.empty")}
					error={
						error
							? error.cause instanceof Error
								? error.cause.message
								: typeof error.cause === "object" && error.cause && "error" in error.cause
									? String(error.cause.error)
									: error.message
							: null
					}
					errorTitle={t("activeTools.error")}
					hasData={tools.length > 0}
					loading={loading}
					loadingLabel={t("activeTools.loading")}
					onRetry={retry}
				>
					{groups.length === 0 ? (
						<EmptyState icon={<SearchX />} size="sm" title={t("activeTools.noMatch")} />
					) : (
						<div className="space-y-4">
							{groups.map(group => (
								<section key={group.source}>
									<SectionLabel className="mb-1.5" count={group.tools.length}>
										{t(`activeTools.source.${group.source}`)}
									</SectionLabel>
									<div className="divide-y divide-(--sc-line)">
										{group.tools.map(tool => (
											<div className="px-3 py-1.5" key={`${group.source}:${tool.name}`}>
												<div className="font-mono text-sc-sm font-medium text-(--sc-text)">{tool.name}</div>
												{tool.description && (
													<div className="mt-0.5 text-sc-sm break-words text-(--sc-text-muted)">
														{tool.description}
													</div>
												)}
											</div>
										))}
									</div>
								</section>
							))}
						</div>
					)}
				</AsyncSection>
			</div>
		</Modal>
	);
}
