import { ChevronDown } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { z } from "zod";
import type { ProviderAccountsResult, ProviderInfo } from "../../../../shared/rpc-types";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { Badge, Button, Checkbox, InlineNotice, ListRow } from "../../common";
import { compareAccounts } from "../accounts/account-order";
import { SettingsSection } from "../SettingsLayout";
import { RetryNotice, runTabRpc, useAsyncAction } from "../shared";
import {
	AGENT_ACCOUNT_POOLS_PATH,
	type AgentAccountPools,
	clearAgentPool,
	parseAgentAccountPools,
	poolFor,
	poolIncludes,
	restrictedProviders,
	serializeAgentAccountPools,
	togglePoolAccount,
} from "./account-pools";
import { listsAccounts } from "./provider-groups";

export interface PoolProvider {
	provider: ProviderInfo;
	result: ProviderAccountsResult | null;
}

const settingsData = z.object({
	values: z.record(z.string(), z.unknown()),
	provenance: z
		.record(z.string(), z.object({ layers: z.array(z.string()), globalValue: z.unknown().optional() }))
		.optional(),
});
const definitionsData = z.object({ agents: z.array(z.object({ name: z.string().min(1) })) });

type Loaded = { pools: AgentAccountPools | null; overridden: boolean; agents: string[] };
type ProviderBlock = {
	id: string;
	name: string;
	accounts: { key: string | null; name: string; id: string }[];
	orphanKeys: string[];
	unreadKeys: string[];
};

function providerBlocks(providers: readonly PoolProvider[], pools: AgentAccountPools, agent: string): ProviderBlock[] {
	const blocks: ProviderBlock[] = [];
	const seen = new Set<string>();
	for (const { provider, result } of providers) {
		const id = result?.credentialProvider;
		if (!result || id === undefined || seen.has(id)) continue;
		seen.add(id);
		const accounts = result.accounts
			.filter(account => account.identityKey !== undefined)
			.map(account => ({
				key: account.identityKey ?? null,
				name: account.label,
				id: String(account.credentialId),
			}))
			.sort(compareAccounts);
		const known = new Set(accounts.map(account => account.key));
		const orphanKeys = (poolFor(pools, agent, id) ?? []).filter(key => !known.has(key));
		blocks.push({ id, name: provider.name, accounts, orphanKeys, unreadKeys: [] });
	}
	const unread = providers.some(({ provider, result }) => listsAccounts(provider) && !result?.credentialProvider);
	for (const id of restrictedProviders(pools, agent)) {
		if (seen.has(id)) continue;
		const keys = [...(poolFor(pools, agent, id) ?? [])];
		blocks.push({ id, name: id, accounts: [], orphanKeys: unread ? [] : keys, unreadKeys: unread ? keys : [] });
	}
	return blocks;
}

function AgentPool(p: {
	agent: string;
	missing: boolean;
	pools: AgentAccountPools;
	providers: readonly PoolProvider[];
	disabled: boolean;
	expanded: boolean;
	onToggleExpanded: () => void;
	onChange: (next: AgentAccountPools) => void;
}) {
	const t = useT();
	const regionId = useId();
	const restricted = restrictedProviders(p.pools, p.agent);
	const keyCount = restricted.reduce((sum, provider) => sum + (poolFor(p.pools, p.agent, provider)?.length ?? 0), 0);
	const summary =
		restricted.length === 0
			? t("accountPools.unrestricted")
			: keyCount === 1
				? t("accountPools.restrictedOne")
				: t("accountPools.restricted", { count: keyCount });
	const checkbox = (provider: string, key: string, label: string, title?: string) => (
		<label
			className="flex min-h-7 min-w-0 items-center gap-2 text-sc-sm text-(--sc-text)"
			data-check-label
			key={key}
			title={title}
		>
			<Checkbox
				checked={poolIncludes(p.pools, p.agent, provider, key)}
				disabled={p.disabled}
				onChange={e => p.onChange(togglePoolAccount(p.pools, p.agent, provider, key, e.target.checked))}
			/>
			<span className="min-w-0 truncate">{label}</span>
		</label>
	);
	return (
		<li>
			<ListRow
				buttonProps={{ "aria-expanded": p.expanded, "aria-controls": regionId }}
				meta={summary}
				onClick={p.onToggleExpanded}
				title={
					<span className="flex min-w-0 items-center gap-1.5">
						<span className="min-w-0 truncate">{p.agent}</span>
						{p.missing && <Badge variant="warning">{t("accountPools.agentMissing")}</Badge>}
					</span>
				}
				titleText={p.agent}
				trailing={
					<ChevronDown
						aria-hidden
						className={cx(
							"omp-disclosure-chevron size-(--sc-icon-sm) text-(--sc-text-muted)",
							p.expanded && "rotate-180",
						)}
					/>
				}
			/>
			{p.expanded && (
				<div className="flex flex-col gap-2 pr-2.5 pb-2 pl-9" id={regionId}>
					{providerBlocks(p.providers, p.pools, p.agent).map(block => (
						<fieldset className="min-w-0" key={block.id}>
							<legend className="pb-0.5 text-sc-sm font-medium text-(--sc-text-muted)">{block.name}</legend>
							{block.accounts.map(account =>
								account.key === null ? (
									<label
										className="flex min-h-7 min-w-0 items-center gap-2 text-sc-sm text-(--sc-text-muted)"
										data-check-label
										key={`none-${account.id}`}
									>
										<Checkbox checked={false} disabled readOnly />
										<span className="min-w-0 truncate">
											{t("accountPools.noIdentity", { account: account.name })}
										</span>
									</label>
								) : (
									checkbox(block.id, account.key, account.name, account.key)
								),
							)}
							{block.orphanKeys.map(key => checkbox(block.id, key, t("accountPools.signedOut", { key }), key))}
							{block.unreadKeys.map(key => checkbox(block.id, key, key))}
						</fieldset>
					))}
					{restricted.length > 0 && (
						<Button
							className="-ml-2 self-start"
							disabled={p.disabled}
							onClick={() => p.onChange(clearAgentPool(p.pools, p.agent))}
							size="sm"
							variant="ghost"
						>
							{t("accountPools.allowAll")}
						</Button>
					)}
				</div>
			)}
		</li>
	);
}

export function AccountPoolsEditor({
	providers,
	sidecarReady,
}: {
	providers: readonly PoolProvider[];
	sidecarReady: boolean;
}) {
	const t = useT();
	const tabRpc = useTabRpc();
	const [loaded, setLoaded] = useState<Loaded | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [loading, setLoading] = useState(false);
	const { busy: saving, run: runSave } = useAsyncAction();
	const [expanded, setExpanded] = useState<string | null>(null);
	const requestVersion = useRef(0);

	const load = useCallback(async () => {
		const version = ++requestVersion.current;
		setLoading(true);
		try {
			const [settings, definitions] = await Promise.all([
				tabRpc.getSettings([AGENT_ACCOUNT_POOLS_PATH]),
				tabRpc.getAgentDefinitions(),
			]);
			if (version !== requestVersion.current) return;
			if (!settings.success) throw new Error(settings.error);
			if (!definitions.success) throw new Error(definitions.error);
			const data = settingsData.parse(settings.data);
			const provenance = data.provenance?.[AGENT_ACCOUNT_POOLS_PATH];
			const agents = definitionsData.parse(definitions.data).agents.map(agent => agent.name);
			setLoaded({
				pools: parseAgentAccountPools(provenance ? provenance.globalValue : data.values[AGENT_ACCOUNT_POOLS_PATH]),
				overridden: provenance?.layers.some(layer => layer === "project" || layer === "overlay") === true,
				agents: [...new Set(agents)],
			});
			setError(null);
		} catch (cause) {
			if (version === requestVersion.current) setError(cause instanceof Error ? cause.message : String(cause));
		} finally {
			if (version === requestVersion.current) setLoading(false);
		}
	}, [tabRpc]);

	useEffect(() => {
		if (sidecarReady) void load();
	}, [sidecarReady, load]);

	const write = (next: AgentAccountPools) => {
		if (!loaded) return;
		const previous = loaded;
		setLoaded({ ...loaded, pools: next });
		void runSave(async () => {
			const res = await runTabRpc(
				() => tabRpc.setSetting(AGENT_ACCOUNT_POOLS_PATH, serializeAgentAccountPools(next)),
				t("accountPools.saveFailed"),
			);
			if (!res.ok) setLoaded(previous);
		});
	};

	const pools = loaded?.pools;
	const agents = loaded ? [...loaded.agents] : [];
	for (const name of pools ? Object.keys(pools) : []) if (!agents.includes(name)) agents.push(name);
	if (loaded && pools && agents.length === 0 && !error) return null;

	return (
		<SettingsSection id="settings-models-account-pools" title={t("accountPools.title")}>
			{error && (
				<RetryNotice
					detail={error}
					disabled={!sidecarReady || loading}
					onRetry={() => void load()}
					title={t("accountPools.loadFailed")}
					tone="danger"
					variant="ghost"
				/>
			)}
			{loaded?.overridden && <InlineNotice title={t("accountPools.overridden")} tone="info" />}
			{loaded && pools === null && (
				<InlineNotice
					title={t("accountPools.unreadable")}
					tone="warning"
					action={
						<Button
							disabled={saving || !sidecarReady}
							onClick={() => void write({})}
							size="sm"
							variant="secondary"
						>
							{t("common.reset")}
						</Button>
					}
				/>
			)}
			{loaded && pools && (
				<ul aria-label={t("accountPools.title")} className="flex flex-col divide-y divide-(--sc-line)">
					{agents.map(agent => (
						<AgentPool
							agent={agent}
							disabled={!sidecarReady || saving}
							expanded={expanded === agent}
							key={agent}
							missing={!loaded.agents.includes(agent)}
							onChange={next => void write(next)}
							onToggleExpanded={() => setExpanded(open => (open === agent ? null : agent))}
							pools={pools}
							providers={providers}
						/>
					))}
				</ul>
			)}
		</SettingsSection>
	);
}
