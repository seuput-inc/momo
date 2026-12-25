/**
 * `momo_bot` in the transcript: an `offer_connector` (FM64, Orca `NativeChatConnectorOfferCard.tsx:103-160`) is the
 * Connect card whose button opens that connector's setup for the bot whose chat this is; any other action, a failure,
 * or an offer outside a bot's own chat keeps the generic view. A paired computer whose bots are not known here says
 * where to connect.
 */
import { useEffect } from "react";
import { BOT_CONNECTOR_SERVICES } from "../../../../shared/bot-connectors";
import { useT } from "../../../lib/i18n";
import { botOfFolder, ensureBots, useBotsStore } from "../../../stores/bots";
import { useRuntimeTabId, useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { ConnectorOfferCard } from "../../bots/BotConnectors";
import { Banner } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { GenericRenderer } from "./GenericRenderer";

export function BotRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial } = props;
	const t = useT();
	const tabId = useRuntimeTabId();
	const tab = useTabsStore(s => s.tabs.find(tab => tab.id === tabId));
	// A remote chat can share a folder spelling with an unrelated bot here: only its own computer's bot counts.
	const bot = useBotsStore(s => botOfFolder(s.state.bots, tab?.cwd, tab?.device));
	const service =
		useWorkspaceAccess() && args.action === "offer_connector" && !isError && !isPartial
			? BOT_CONNECTOR_SERVICES.find(known => known === args.service)
			: undefined;
	const offer = !!service;
	useEffect(() => {
		if (offer) ensureBots();
	}, [offer]);
	if (!service) return <GenericRenderer {...props} />;
	if (tab?.device && !bot)
		return (
			<Banner data-connector-offer={service} variant="neutral">
				{t("bots.connectors.offer.onHost", { service: t(`bots.connectors.service.${service}`) })}
			</Banner>
		);
	return bot ? <ConnectorOfferCard bot={bot} service={service} /> : <GenericRenderer {...props} />;
}
