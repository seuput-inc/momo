/**
 * An approved plugin panel's surface, drawn by Momo's shared A2UI surface (`A2uiSurfaceBody`, a chunk of its own).
 * The surface is a static A2UI v1.0 message list from inside the plugin's folder, read through the core, which answers
 * only an approved panel. It runs through the same catalog-only `A2uiSession` the agent's cards use: no script, no
 * element the catalog does not draw, no function that reaches the agent; and it is drawn inert, so no button acts.
 */
import { useEffect, useState } from "react";
import type { PluginUiSurface } from "../../../shared/plugin-ui";
import { A2uiSurfaceBody } from "../../lib/a2ui/A2uiSurfaceBody";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { refreshPluginUi } from "../../stores/plugin-ui";
import type { PanelPlugin } from "../../stores/ui";
import { InlineNotice, SkeletonRows } from "../common";

type Read = { status: "loading" } | { status: "error"; message: string } | { status: "ready"; messages: unknown[] };

/** The surface's messages: a JSON list of A2UI envelopes, or `{messages: [...]}`. */
export function panelMessages(content: string): unknown[] | null {
	let parsed: unknown;
	try {
		parsed = JSON.parse(content);
	} catch {
		return null;
	}
	if (Array.isArray(parsed)) return parsed;
	if (typeof parsed === "object" && parsed !== null && Array.isArray((parsed as { messages?: unknown }).messages))
		return (parsed as { messages: unknown[] }).messages;
	return null;
}

export default function PluginPanelView({ panel }: { panel: PanelPlugin }) {
	const t = useT();
	const rpc = useTabRpc();
	const [read, setRead] = useState<Read>({ status: "loading" });

	useEffect(() => {
		let live = true;
		rpc.readPluginUiSurface(panel.plugin, panel.id).then(
			res => {
				if (!live) return;
				const data = res.data as PluginUiSurface | undefined;
				const messages = res.success && data?.kind === "panel" ? panelMessages(data.content) : null;
				if (messages) setRead({ status: "ready", messages });
				else {
					// No longer approved: the listing is read again and the slot shows its empty state.
					if (!res.success) refreshPluginUi();
					setRead({ status: "error", message: res.success ? t("pluginUi.panel.malformed") : res.error });
				}
			},
			(cause: unknown) => live && setRead({ status: "error", message: String(cause) }),
		);
		return () => {
			live = false;
		};
	}, [rpc, panel.plugin, panel.id, t]);

	if (read.status === "loading") return <SkeletonRows label={t("common.loading")} widths={[60, 44, 70]} />;
	if (read.status === "error")
		return (
			<div className="p-3">
				<InlineNotice live title={read.message} tone="danger" />
			</div>
		);
	return (
		<div className="flex min-h-0 flex-col gap-3 overflow-auto p-4" data-plugin-panel={`${panel.plugin}/${panel.id}`}>
			<h2 className="text-sc-sm font-medium text-(--sc-text)">{panel.title}</h2>
			<A2uiSurfaceBody inert messages={read.messages} showErrors />
		</div>
	);
}
