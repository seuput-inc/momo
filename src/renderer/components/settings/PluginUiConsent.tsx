/**
 * Settings › Plugins: the panels and file editors the tab's plugins bring (`src/shared/plugin-ui.ts`), each with what
 * it asks for and the person's decision. Nothing mounts before Approve; an update that asks for more (a new file
 * type, the edit permission, every file) shows what grew and waits for Approve again; Decline or Revoke keeps it
 * unmounted. A pattern that matches every file is approved only through a confirmation that names the takeover.
 * Approving is the owner's: a paired page without `extensions-admin` and another computer are refused by main.
 */
import { Puzzle } from "lucide-react";
import { useState } from "react";
import type { PluginUiContribution, PluginUiDecision, PluginUiListing } from "../../../shared/plugin-ui";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { refreshPluginUi, usePluginUi, usePluginUiStore } from "../../stores/plugin-ui";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Badge, type BadgeVariant, Button, ConfirmDialog } from "../common";

const STATE_VARIANT: Record<PluginUiContribution["state"], BadgeVariant> = {
	approved: "success",
	pending: "attention",
	held: "warning",
	declined: "muted",
	invalid: "error",
};

function rowKey(c: PluginUiContribution, index: number): string {
	return `${c.plugin}\u0000${c.id}\u0000${index}`;
}

function Asks({ contribution }: { contribution: PluginUiContribution }) {
	const t = useT();
	const lines: string[] = [];
	if (contribution.state === "invalid") lines.push(t("pluginUi.problem", { problem: contribution.problem ?? "" }));
	else {
		if (contribution.patterns.length > 0)
			lines.push(t("pluginUi.asks.patterns", { patterns: contribution.patterns.join(", ") }));
		if (contribution.permissions.includes("edit")) lines.push(t("pluginUi.asks.edit"));
		if (contribution.wildcard) lines.push(t("pluginUi.asks.wildcard"));
	}
	const growth = contribution.growth;
	if (contribution.state === "held" && growth) {
		const grew = [
			...growth.patterns,
			...growth.permissions.map(p => (p === "edit" ? t("pluginUi.growth.edit") : p)),
			...(growth.wildcard ? [t("pluginUi.growth.wildcard")] : []),
			...(growth.kind ? [t("pluginUi.growth.kind")] : []),
		];
		lines.push(t("pluginUi.growth", { items: grew.join(", ") }));
	}
	return (
		<ul className="flex flex-col gap-0.5 text-sc-xs text-(--sc-text-muted)">
			{lines.map(line => (
				<li className="[overflow-wrap:anywhere]" key={line}>
					{line}
				</li>
			))}
		</ul>
	);
}

export function PluginUiConsent({ visible }: { visible: boolean }) {
	const t = useT();
	const rpc = useTabRpc();
	const activeTabId = useTabsStore(s => s.activeTabId);
	const tab = activeTabId ?? "active";
	const contributions = usePluginUi(rpc, tab, visible);
	const [busy, setBusy] = useState<string | null>(null);
	const [confirmWildcard, setConfirmWildcard] = useState<PluginUiContribution | null>(null);

	const decide = async (c: PluginUiContribution, decision: PluginUiDecision, acknowledgeWildcard = false) => {
		const key = `${c.plugin}\u0000${c.id}`;
		setBusy(key);
		try {
			const res = await rpc.pluginUiConsent({
				plugin: c.plugin,
				contribution: c.id,
				decision,
				acknowledgeWildcard,
			});
			if (!res.success) {
				toastError({ title: t("pluginUi.consentFailed"), error: res });
				return;
			}
			const listing = res.data as PluginUiListing | undefined;
			const store = usePluginUiStore.getState();
			if (listing?.contributions) store.setListing(tab, listing.contributions, store.generation);
			// Every other reader (the Files viewer, the panel) reads its listing again: a revoke unmounts at once.
			refreshPluginUi();
		} catch (cause) {
			toastError({ title: t("pluginUi.consentFailed"), error: cause });
		} finally {
			setBusy(null);
		}
	};

	if (!visible || contributions.length === 0) return null;
	return (
		<section aria-label={t("pluginUi.title")} className="flex flex-col gap-2" data-plugin-ui-consent="">
			<div className="flex items-center gap-2">
				<Puzzle aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-muted)" />
				<h3 className="text-sc-sm font-medium text-(--sc-text)">{t("pluginUi.title")}</h3>
			</div>
			<p className="text-sc-xs text-(--sc-text-muted)">{t("pluginUi.description")}</p>
			<div className="divide-y divide-(--sc-divider) border-y border-(--sc-divider)">
				{contributions.map((c, index) => {
					const key = `${c.plugin}\u0000${c.id}`;
					const pending = busy === key;
					const asking = c.state === "pending" || c.state === "held" || c.state === "declined";
					return (
						<div
							className={cx("flex flex-wrap items-start gap-2 py-2", c.state === "invalid" && "opacity-80")}
							data-plugin-ui-row={`${c.plugin}/${c.id}`}
							data-plugin-ui-state={c.state}
							key={rowKey(c, index)}
						>
							<div className="flex min-w-0 flex-1 flex-col gap-1">
								<div className="flex flex-wrap items-center gap-1.5">
									<span className="min-w-0 truncate text-sc-sm text-(--sc-text)">{c.title || c.id}</span>
									{c.kind && <Badge variant="muted">{t(`pluginUi.kind.${c.kind}`)}</Badge>}
									<Badge variant={STATE_VARIANT[c.state]}>{t(`pluginUi.state.${c.state}`)}</Badge>
								</div>
								<span className="text-sc-xs text-(--sc-text-subtle)">
									{c.version ? `${c.plugin} v${c.version}` : c.plugin}
								</span>
								<Asks contribution={c} />
							</div>
							<div className="flex shrink-0 flex-wrap items-center gap-1.5">
								{asking && (
									<Button
										disabled={busy !== null}
										loading={pending}
										onClick={() => (c.wildcard ? setConfirmWildcard(c) : void decide(c, "approve"))}
										size="sm"
										variant="primary"
									>
										{t("pluginUi.approve")}
									</Button>
								)}
								{(c.state === "pending" || c.state === "held") && (
									<Button disabled={busy !== null} onClick={() => void decide(c, "decline")} size="sm">
										{t("pluginUi.decline")}
									</Button>
								)}
								{c.state === "approved" && c.kind === "panel" && (
									<Button
										onClick={() => {
											const ui = useUiStore.getState();
											ui.closeDestination();
											ui.openPluginPanel({ plugin: c.plugin, id: c.id, title: c.title });
										}}
										size="sm"
									>
										{t("pluginUi.open")}
									</Button>
								)}
								{c.state === "approved" && (
									<Button
										disabled={busy !== null}
										loading={pending}
										onClick={() => void decide(c, "decline")}
										size="sm"
										variant="ghost"
									>
										{t("pluginUi.revoke")}
									</Button>
								)}
							</div>
						</div>
					);
				})}
			</div>
			<ConfirmDialog
				confirmLabel={t("pluginUi.wildcard.confirm")}
				message={t("pluginUi.wildcard.message", {
					title: confirmWildcard?.title ?? "",
					plugin: confirmWildcard?.plugin ?? "",
				})}
				onCancel={() => setConfirmWildcard(null)}
				onConfirm={() => {
					const c = confirmWildcard;
					setConfirmWildcard(null);
					if (c) void decide(c, "approve", true);
				}}
				open={confirmWildcard !== null}
				title={t("pluginUi.wildcard.title")}
			/>
		</section>
	);
}
