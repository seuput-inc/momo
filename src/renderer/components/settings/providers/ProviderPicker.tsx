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
import { compareProviderNames, sortProvidersByName } from "./provider-marks";

interface FeaturedCardData {
	def: (typeof FEATURED_PROVIDERS)[number];
	startId: string;
	apiKeyId: string | null;
	connected: boolean;
	mark: ProviderInfo;
	label: string;
}

function featuredCards(providers: readonly ProviderInfo[], showConnected: boolean): FeaturedCardData[] {
	const byId = new Map(providers.map(provider => [provider.id, provider]));
	const cards: FeaturedCardData[] = [];
	for (const def of FEATURED_PROVIDERS) {
		const primary = byId.get(def.id);
		const secondary = def.apiKeyId ? byId.get(def.apiKeyId) : undefined;
		const connected = primary?.authenticated === true || secondary?.authenticated === true;
		if (connected && !showConnected) continue;
		const startable = primary?.loginAvailable ? primary : secondary?.loginAvailable ? secondary : undefined;
		const mark = primary ?? secondary;
		if ((!connected && !startable) || !mark) continue;
		cards.push({
			def,
			startId: startable?.id ?? mark.id,
			apiKeyId: startable === primary && secondary?.loginAvailable ? secondary.id : null,
			connected,
			mark,
			label: providerLabel(mark),
		});
	}
	return cards.sort((a, b) => compareProviderNames(a.label, b.label));
}

/** Both groups share one column grid, so the featured cards and the other rows line up: 3 across in the add dialog. */
const COLUMNS_CLS = "grid-cols-1 @xs:grid-cols-2 @lg:grid-cols-3 @4xl:grid-cols-4";

const HEADING_CLS = "px-2 text-sc-xs font-semibold tracking-(--sc-tracking-tight) text-(--sc-text-muted) uppercase";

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
	onAddCustom?: () => void;
	autoFocusSearch?: boolean;
	showConnectedFeatured?: boolean;
	headingLevel?: 2 | 4;
}) {
	const Heading = headingLevel === 2 ? "h2" : "h4";
	const t = useT();
	const [query, setQuery] = useState("");
	const { providers, loading, loginReady } = catalog;
	const unread = providers.length === 0 && (catalog.error !== null || !catalog.sidecarReady);
	const canConnect = loginReady && !login.busy;
	const searching = query.trim().length > 0;
	const featured = searching ? [] : featuredCards(providers, showConnectedFeatured);
	const featuredIds = new Set(featured.flatMap(card => [card.def.id, card.def.apiKeyId ?? ""]));
	const available = sortProvidersByName(
		providers.filter(
			p => !p.authenticated && p.loginAvailable && !featuredIds.has(p.id) && providerMatches(p, query),
		),
	);
	const busyId = (id: string) => busyProvider === id || (login.state.running && login.state.providerId === id);

	return (
		<div className="@container flex flex-col gap-1">
			<SearchField
				autoFocus={autoFocusSearch}
				label={t("providerList.search")}
				onKeyDown={event => {
					const only = available.length === 1 ? available[0] : undefined;
					if (event.key === "Enter" && !isImeKeyEvent(event) && only && searching && canConnect)
						void login.start(only.id);
				}}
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
							<Heading className={HEADING_CLS}>{t("providers.featured.title")}</Heading>
							<ul className={`grid gap-x-2 gap-y-1.5 ${COLUMNS_CLS}`}>
								{featured.map(card => {
									const { def, startId, apiKeyId, connected, mark } = card;
									const subscription = def.kind === "subscription" && startId === def.id;
									const busy = busyId(startId);
									const frame = "flex min-h-11 w-full items-center gap-2.5 px-2.5 py-2 text-start";
									const hint =
										def.id === "anthropic"
											? t("providers.featured.methodsShort")
											: t(
													subscription
														? "providers.featured.subscriptionShort"
														: "providers.featured.apiKeyShort",
												);
									return (
										<li className="flex min-w-0 flex-col" data-featured-provider={def.id} key={def.id}>
											{connected ? (
												<Card
													className={frame}
													data-provider-connected={def.id}
													padding="none"
													radius="lg"
													surface="1"
												>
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
													disabled={!canConnect || busy}
													onClick={() => void login.start(startId)}
													padding="none"
													radius="lg"
													surface="1"
												>
													<ProviderMark provider={mark} />
													<span className="flex min-w-0 flex-1 flex-col">
														<span className="line-clamp-2 text-sc-md leading-tight font-medium break-words">
															{card.label}
														</span>
														<span className="truncate text-sc-xs text-(--sc-text-muted)">{hint}</span>
													</span>
													{busy && <Spinner size="sm" spin />}
												</Card>
											)}
											{!connected && apiKeyId && (
												<LinkButton
													className="self-start pt-1 pl-10 text-sc-xs"
													data-provider-connect={apiKeyId}
													disabled={!canConnect || busyId(apiKeyId)}
													onClick={() => void login.start(apiKeyId)}
													tone="muted"
												>
													{t("providers.featured.apiKeyAction")}
												</LinkButton>
											)}
										</li>
									);
								})}
							</ul>
						</section>
					)}
					{available.length > 0 && !searching && featured.length > 0 && (
						<Heading className={`${HEADING_CLS} pt-1`}>{t("providers.other.title")}</Heading>
					)}
					{available.length > 0 && (
						<ul
							aria-label={t("providers.add")}
							className={`grid gap-x-2 gap-y-0.5 ${COLUMNS_CLS}`}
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
