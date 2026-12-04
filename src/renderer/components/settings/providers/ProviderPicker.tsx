/**
 * "Add a provider" in Settings › Models & providers: every provider that can sign in and is not
 * connected yet, as a dense grid of brand mark + name, sorted by company, searchable. A click
 * starts the same stock sign-in as before (its inline panel renders in ProvidersSection). A
 * provider omp lists but cannot sign in (nothing to connect: a models.yml endpoint, an env
 * key) is not offered here; custom endpoints have their own section.
 */

import { useState } from "react";
import type { ProviderInfo } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import {
	Badge,
	Banner,
	Button,
	Card,
	EmptyState,
	LinkButton,
	ListRow,
	SearchField,
	SkeletonRows,
	Spinner,
} from "../../common";
import type { ProviderCatalog } from "./ProviderList";
import type { ProviderLogin } from "./ProviderLogin";
import { ProviderMark } from "./ProviderMark";
import { FEATURED_PROVIDERS, providerMatches } from "./provider-catalog";
import { providerLabel } from "./provider-groups";
import { sortProvidersByCompany } from "./provider-marks";

export function ProviderPicker({
	catalog,
	login,
	busyProvider = null,
	onAddCustom,
	autoFocusSearch = false,
	showConnectedFeatured = false,
	headingLevel = 4,
}: {
	catalog: ProviderCatalog;
	login: ProviderLogin;
	busyProvider?: string | null;
	/** Offered when a search finds nothing. */
	onAddCustom?: () => void;
	autoFocusSearch?: boolean;
	/** First run lists a connected featured provider as connected; Settings already lists those above. */
	showConnectedFeatured?: boolean;
	/** The group headings' level: one under the heading that holds the picker (first run's h1, a Settings section's h3). */
	headingLevel?: 2 | 4;
}) {
	const Heading = headingLevel === 2 ? "h2" : "h4";
	const t = useT();
	const [query, setQuery] = useState("");
	const { providers, loading, loginReady } = catalog;
	// No list was read (it failed, or no omp answers yet): nothing can be said about what is connected, so the picker
	// never claims every provider is (the failure notice beside it says why).
	const unread = providers.length === 0 && (catalog.error !== null || !catalog.sidecarReady);
	const canConnect = loginReady && !login.busy;
	const searching = query.trim().length > 0;
	const featured = searching ? [] : featuredCards(providers, showConnectedFeatured);
	const featuredIds = new Set(featured.flatMap(card => [card.def.id, card.def.apiKeyId ?? ""]));
	const available = sortProvidersByCompany(
		providers.filter(
			provider =>
				!provider.authenticated &&
				provider.loginAvailable &&
				!featuredIds.has(provider.id) &&
				providerMatches(provider, query),
		),
	);
	const busyId = (id: string) => busyProvider === id || (login.state.running && login.state.providerId === id);
	return (
		<div className="flex flex-col gap-1">
			<SearchField
				autoFocus={autoFocusSearch}
				onKeyDown={event => {
					// A search that narrows to one provider: Enter signs in to it.
					const only = available.length === 1 ? available[0] : undefined;
					if (event.key === "Enter" && !isImeKeyEvent(event) && only && searching && canConnect)
						void login.start(only.id);
				}}
				label={t("providerList.search")}
				onValueChange={setQuery}
				placeholder={t("providerList.searchPlaceholder")}
				value={query}
			/>
			{!loginReady && providers.length > 0 && (
				<Banner className="mt-1" compact data-provider-picker-offline variant="neutral">
					{t("providers.notConnected")}
				</Banner>
			)}
			{loading && providers.length === 0 ? (
				<SkeletonRows className="py-2" label={t("providerList.loading")} widths={[60, 44, 70, 52]} />
			) : unread ? null : available.length === 0 && featured.length === 0 ? (
				<EmptyState
					actions={
						onAddCustom && (
							<Button onClick={onAddCustom} size="sm" variant="secondary">
								{t("providerList.addCustom")}
							</Button>
						)
					}
					className="py-6"
					description={searching ? t("providerList.noMatchHint") : undefined}
					size="sm"
					title={searching ? t("providerList.noMatch", { query: query.trim() }) : t("providers.picker.none")}
				/>
			) : (
				<>
					{featured.length > 0 && (
						<section
							aria-label={t("providers.featured.title")}
							className="mt-3 mb-2 flex flex-col gap-1.5"
							data-featured-providers
						>
							<Heading className="px-2 text-sc-xs font-semibold tracking-(--sc-tracking-tight) text-(--sc-text-muted) uppercase">
								{t("providers.featured.title")}
							</Heading>
							<ul className="grid grid-cols-[repeat(auto-fill,minmax(15rem,1fr))] gap-2">
								{featured.map(card => (
									<FeaturedCard
										busyId={busyId}
										card={card}
										key={card.def.id}
										login={login}
										loginReady={canConnect}
									/>
								))}
							</ul>
						</section>
					)}
					{available.length > 0 && !searching && featured.length > 0 && (
						<Heading className="px-2 pt-1 text-sc-xs font-semibold tracking-(--sc-tracking-tight) text-(--sc-text-muted) uppercase">
							{t("providers.other.title")}
						</Heading>
					)}
					{available.length > 0 && (
						<ul
							aria-label={t("providers.add")}
							className="grid grid-cols-[repeat(auto-fill,minmax(min(11rem,calc(50%_-_0.25rem)),1fr))] gap-x-1 gap-y-0.5"
							data-provider-picker
						>
							{available.map(provider => {
								const busy = busyId(provider.id);
								return (
									<li key={provider.id}>
										<ListRow
											buttonProps={{
												"aria-label": t("providers.picker.connect", { provider: provider.name }),
												"data-provider-connect": provider.id,
											}}
											disabled={!canConnect || busy}
											leading={<ProviderMark provider={provider} />}
											meta={busy ? <Spinner size="sm" spin /> : undefined}
											onClick={() => void login.start(provider.id)}
											title={provider.name}
										/>
									</li>
								);
							})}
						</ul>
					)}
				</>
			)}
		</div>
	);
}

interface FeaturedCardData {
	def: (typeof FEATURED_PROVIDERS)[number];
	/** The stock login the card's main action runs. */
	startId: string;
	/** The stock API-key login offered as the second action, when the card has both. */
	apiKeyId: string | null;
	connected: boolean;
	mark: ProviderInfo;
	/** Brand plus the plan stock's live name carries (`providerLabel`). */
	label: string;
}

/** The featured providers this catalog can sign in to (or already has), in the featured order. */
function featuredCards(providers: readonly ProviderInfo[], showConnected: boolean): FeaturedCardData[] {
	const byId = new Map(providers.map(provider => [provider.id, provider]));
	const cards: FeaturedCardData[] = [];
	for (const def of FEATURED_PROVIDERS) {
		const primary = byId.get(def.id);
		const secondary = def.apiKeyId ? byId.get(def.apiKeyId) : undefined;
		const connected = primary?.authenticated === true || secondary?.authenticated === true;
		if (connected ? !showConnected : false) continue;
		const startable = primary?.loginAvailable ? primary : secondary?.loginAvailable ? secondary : undefined;
		if (!connected && !startable) continue;
		const mark = primary ?? secondary;
		if (!mark) continue;
		cards.push({
			def,
			startId: startable?.id ?? mark.id,
			apiKeyId: startable === primary && secondary?.loginAvailable ? secondary.id : null,
			connected,
			mark,
			label: providerLabel(mark),
		});
	}
	return cards;
}

function FeaturedCard({
	card,
	login,
	busyId,
	loginReady,
}: {
	card: FeaturedCardData;
	login: ProviderLogin;
	busyId: (id: string) => boolean;
	loginReady: boolean;
}) {
	const t = useT();
	const { def, startId, apiKeyId, connected, mark } = card;
	const subscription = def.kind === "subscription" && startId === def.id;
	const busy = busyId(startId);
	const frame = "flex min-h-11 w-full items-center gap-3 px-3 py-2";
	return (
		<li className="flex flex-col" data-featured-provider={def.id}>
			{connected ? (
				<Card className={frame} data-provider-connected={def.id} padding="none" radius="lg" surface="1">
					<ProviderMark provider={mark} />
					<span className="line-clamp-2 min-w-0 flex-1 text-sc-md font-medium break-words text-(--sc-text)">
						{card.label}
					</span>
					<Badge dot variant="success">
						{t("providerList.connected")}
					</Badge>
				</Card>
			) : (
				<Card
					aria-label={t("providers.picker.connect", { provider: card.label })}
					as="button"
					className={`${frame} text-(--sc-text)`}
					data-provider-connect={startId}
					disabled={!loginReady || busy}
					onClick={() => void login.start(startId)}
					padding="none"
					radius="lg"
					surface="1"
				>
					<ProviderMark provider={mark} />
					<span className="flex min-w-0 flex-1 flex-col">
						<span className="line-clamp-2 text-sc-md font-medium break-words">{card.label}</span>
						<span className="truncate text-sc-sm text-(--sc-text-muted)">
							{def.id === "anthropic"
								? t("providers.claude.methods")
								: t(subscription ? "providers.featured.subscription" : "providers.featured.apiKey")}
						</span>
					</span>
					{busy ? (
						<Spinner size="sm" spin />
					) : (
						<span className="shrink-0 text-sc-sm font-medium text-(--sc-accent)">
							{t(
								subscription && def.id !== "anthropic"
									? "providers.featured.signIn"
									: "providers.featured.connect",
							)}
						</span>
					)}
				</Card>
			)}
			{!connected && apiKeyId && (
				<LinkButton
					className="flex min-h-11 items-center self-start pl-11 text-sc-sm"
					data-provider-connect={apiKeyId}
					disabled={!loginReady || busyId(apiKeyId)}
					onClick={() => void login.start(apiKeyId)}
					tone="muted"
				>
					{t("providers.featured.apiKeyAction")}
				</LinkButton>
			)}
		</li>
	);
}
