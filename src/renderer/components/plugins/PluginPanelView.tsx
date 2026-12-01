/**
 * An approved plugin panel's surface, drawn by Momo's A2UI views (`lib/a2ui`), a chunk of its own. The surface is a
 * static A2UI v1.0 message list from inside the plugin's folder, read through the core, which answers only an approved
 * panel. It runs through the same catalog-only `A2uiSession` the agent's cards use: no script, no element the catalog
 * does not draw, no function that reaches the agent; and it is drawn inert, so no button of it acts.
 */
import { useEffect, useLayoutEffect, useMemo, useState, useSyncExternalStore } from "react";
import type { PluginUiSurface } from "../../../shared/plugin-ui";
import { A2uiSession } from "../../lib/a2ui/session";
import { SurfaceView } from "../../lib/a2ui/views/SurfaceView";
import { uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { refreshPluginUi } from "../../stores/plugin-ui";
import type { PanelPlugin } from "../../stores/ui";
import { InlineNotice, SkeletonRows } from "../common";

const CALL_KEY = "plugin-panel";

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
	const session = useMemo(() => new A2uiSession(uiLocale()), []);
	useEffect(() => () => session.dispose(), [session]);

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

	useLayoutEffect(() => {
		if (read.status !== "ready") return;
		session.sync([{ id: CALL_KEY, key: CALL_KEY, messages: read.messages, streaming: false, refused: false }]);
	}, [session, read]);
	useSyncExternalStore(session.subscribe, () => session.version);

	if (read.status === "loading") return <SkeletonRows label={t("common.loading")} widths={[60, 44, 70]} />;
	if (read.status === "error")
		return (
			<div className="p-3">
				<InlineNotice live title={read.message} tone="danger" />
			</div>
		);
	const drawn = session.call(CALL_KEY);
	const surfaces = [...(drawn?.surfaces ?? [])].flatMap(id => {
		const surface = session.surface(id);
		return surface ? [surface] : [];
	});
	return (
		<div className="flex min-h-0 flex-col gap-3 overflow-auto p-4" data-plugin-panel={`${panel.plugin}/${panel.id}`}>
			<h2 className="text-sc-sm font-medium text-(--sc-text)">{panel.title}</h2>
			{drawn && drawn.errors.length > 0 && (
				<InlineNotice
					detail={drawn.errors.map(e => e.error.message).join("\n")}
					title={t("pluginUi.panel.malformed")}
					tone="warning"
				/>
			)}
			{surfaces.map(surface => (
				<SurfaceView inert key={surface.id} surface={surface} />
			))}
		</div>
	);
}
