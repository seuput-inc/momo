import { Shuffle, Trash2 } from "lucide-react";
import { useMemo, useState } from "react";
import { HIDDEN_ROLE_IDS } from "../../../../resources/gui-bridge/model-role-contracts";
import type { SettingProvenance } from "../../../shared/rpc-types";
import { useLang, useT } from "../../lib/i18n";
import { useModelStore } from "../../stores/model";
import { Badge, Button, ChoiceCards, EmptyState, IconButton, InlineNotice, Switch } from "../common";
import {
	asChainRecord,
	type ChainContext,
	type ChainRecord,
	chainKeyFor,
	chainRows,
	FALLBACK_CHAINS_PATH,
	FALLBACK_ON_PATH,
	FALLBACK_TRIGGERS,
	isFallbackTrigger,
	keyCovers,
	MODEL_FALLBACK_PATH,
	moveEntry,
	RETRY_ENABLED_PATH,
	removeEntry,
	sameJson,
	selectorKind,
	serializeChains,
	withChain,
	withoutChain,
} from "./fallback-chains";
import { type ModelValueGroup, ModelValueSelect, modelValueGroups } from "./ModelValueSelect";
import { ProviderMark } from "./providers/ProviderMark";
import { shortProviderName } from "./providers/provider-groups";
import { SettingsRow, SettingsSection } from "./SettingsLayout";
import { useSettingsData } from "./settings-data";
import { OrderedItemControls, resolveRoleName, roleRank, useModelRoles, useSchemaSettingWriter } from "./shared";
import { useModelText } from "./use-model-text";

export function FallbackModelsSection() {
	const t = useT();
	const { lang } = useLang();
	const { schema, values, sidecarReady } = useSettingsData();
	const providers = useModelStore(state => state.providers);
	const models = useModelStore(state => state.availableModels);
	const findEntry = (path: string) => schema?.entries.find(entry => entry.path === path);
	const chainsEntry = findEntry(FALLBACK_CHAINS_PATH);
	const onEntry = findEntry(FALLBACK_ON_PATH);
	const switchEntry = findEntry(MODEL_FALLBACK_PATH);
	const retryEntry = findEntry(RETRY_ENABLED_PATH);
	const { roles } = useModelRoles(chainsEntry !== undefined);
	const writer = useSchemaSettingWriter([chainsEntry?.provenance, onEntry?.provenance]);
	const [draft, setDraft] = useState<string | null>(null);
	const modelName = useModelText();

	const used = useMemo(() => {
		const bySelector = new Map<string, { selector: string; roles: string[] }>();
		for (const role of [...roles].sort((a, b) => roleRank(a.id) - roleRank(b.id))) {
			const selector = role.effective?.model;
			if (!selector || role.section !== "chat" || role.hidden || HIDDEN_ROLE_IDS.includes(role.id)) continue;
			const known = bySelector.get(selector);
			if (known) known.roles.push(role.id);
			else bySelector.set(selector, { selector, roles: [role.id] });
		}
		return [...bySelector.values()];
	}, [roles]);

	if (!chainsEntry) return null;

	const valueAt = (path: string, fallback: unknown) => (Object.hasOwn(values, path) ? values[path] : fallback);
	const chains = asChainRecord(valueAt(FALLBACK_CHAINS_PATH, chainsEntry.value));
	const provenance = writer.saved[FALLBACK_CHAINS_PATH] ?? chainsEntry.provenance;
	const globalLayer: ChainRecord = provenance
		? provenance.layers.includes("global")
			? asChainRecord(provenance.globalValue)
			: {}
		: chains;
	const otherLayer = (layers: SettingProvenance["layers"] | undefined) => layers?.find(layer => layer !== "global");
	const enabled = valueAt(MODEL_FALLBACK_PATH, switchEntry?.value) !== false;
	const retriesOff = retryEntry !== undefined && valueAt(RETRY_ENABLED_PATH, retryEntry.value) === false;
	const triggerValue = valueAt(FALLBACK_ON_PATH, onEntry?.value ?? onEntry?.default);
	const trigger = isFallbackTrigger(triggerValue) ? triggerValue : null;
	const triggerSource = otherLayer((writer.saved[FALLBACK_ON_PATH] ?? onEntry?.provenance)?.layers);
	const busy = writer.saving || !sidecarReady;

	const roleName = (id: string) => resolveRoleName(roles, lang, id);
	const providerName = (id: string) => shortProviderName(providers.find(p => p.id === id) ?? { id, name: id });
	const keyText = (key: string): string => {
		const kind = selectorKind(key);
		if (kind.kind === "model") return modelName(key);
		if (kind.kind === "provider") return t("fallback.key.provider", { provider: providerName(kind.provider) });
		if (kind.kind === "default") return t("fallback.key.default");
		if (kind.kind === "role")
			return roles.some(r => r.id === kind.role) ? t("fallback.key.role", { role: roleName(kind.role) }) : key;
		return key;
	};
	const entryText = (entry: string): string => {
		const kind = selectorKind(entry);
		if (kind.kind === "model") return modelName(entry);
		if (kind.kind === "provider") return t("fallback.entry.sameModel", { provider: providerName(kind.provider) });
		return entry;
	};
	const providerOf = (selector: string) => {
		const kind = selectorKind(selector);
		return kind.kind === "model" || kind.kind === "provider" ? kind.provider : undefined;
	};
	const entryProblem = (entry: string): string | null => {
		const kind = selectorKind(entry);
		if (providers.length === 0 || (kind.kind !== "model" && kind.kind !== "provider")) return null;
		const provider = providers.find(candidate => candidate.id === kind.provider);
		if (!provider) return t("fallback.entry.missing");
		if (provider.disabled) return t("modelRoles.account.off");
		if (!provider.authenticated) return t("modelRoles.account.signedOut");
		return kind.kind === "model" && !models.some(m => m.provider === kind.provider && m.id === kind.id)
			? t("fallback.entry.missing")
			: null;
	};

	const context: ChainContext = {
		chains,
		roleModels: Object.fromEntries(
			roles.flatMap(role => (role.model && role.effective?.model ? [[role.id, role.effective.model]] : [])),
		),
		kindRoles: new Set(roles.filter(role => role.section === "kind").map(role => role.id)),
		isProvider: id => providers.some(provider => provider.id === id),
	};
	const winners = new Map(used.map(model => [model.selector, chainKeyFor(context, model.selector, model.roles[0])]));
	const commit = (path: string, value: unknown, landed: (effective: unknown) => boolean, what: string) =>
		writer.write(path, value, { landed, overriddenMessage: t("fallback.overridden", { row: what }) });
	const writeChains = (next: Record<string, unknown>, key: string) =>
		commit(
			FALLBACK_CHAINS_PATH,
			serializeChains(next),
			effective => sameJson(asChainRecord(effective)[key], next[key]),
			keyText(key),
		);
	const setChain = async (key: string, chain: readonly string[]) => {
		if (await writeChains(withChain(globalLayer, key, chain), key))
			setDraft(pending => (pending === key ? null : pending));
	};
	const removeRow = (key: string) => {
		if (!Object.hasOwn(chains, key)) setDraft(null);
		else void writeChains(withoutChain(globalLayer, key), key);
	};

	const rows = chainRows(chains);
	if (draft && !Object.hasOwn(chains, draft)) rows.push({ key: draft, chain: [] });

	const pickerGroups = (exclude: ReadonlySet<string>, services: boolean): ModelValueGroup[] => {
		const roleOptions = used
			.filter(model => !exclude.has(model.selector))
			.map(model => ({
				value: model.selector,
				label: modelName(model.selector),
				provider: providerOf(model.selector),
				fullName: models.find(candidate => `${candidate.provider}/${candidate.id}` === model.selector)?.name,
				suffix: model.roles.map(roleName).join(" · "),
			}));
		const serviceOptions = services
			? providers
					.filter(p => p.authenticated && !p.disabled && !exclude.has(`${p.id}/*`))
					.map(p => ({
						value: `${p.id}/*`,
						label: t("fallback.key.provider", { provider: shortProviderName(p) }),
						provider: p.id,
					}))
			: [];
		const listed = new Set([...exclude, ...used.map(model => model.selector)]);
		return [
			...(roleOptions.length > 0 ? [{ label: t("fallback.add.roles"), options: roleOptions }] : []),
			...(serviceOptions.length > 0 ? [{ label: t("fallback.add.services"), options: serviceOptions }] : []),
			...modelValueGroups(models, providers)
				.map(group => ({ ...group, options: group.options.filter(option => !listed.has(option.value)) }))
				.filter(group => group.options.length > 0),
		];
	};

	const enableNotice = (
		path: string,
		attr: string,
		titleKey: string,
		actionKey: string,
		whatKey: string,
		tone: "info" | "warning",
	) => (
		<InlineNotice
			action={
				<Button
					{...{ [attr]: "" }}
					disabled={busy}
					onClick={() => void commit(path, true, effective => effective === true, t(whatKey))}
					size="sm"
					variant="secondary"
				>
					{t(actionKey)}
				</Button>
			}
			title={t(titleKey)}
			tone={tone}
		/>
	);

	return (
		<SettingsSection
			actions={
				switchEntry ? (
					<Switch
						checked={enabled}
						data-fallback-switch=""
						disabled={busy}
						label={t("fallback.switch")}
						onCheckedChange={next =>
							void commit(MODEL_FALLBACK_PATH, next, effective => effective === next, t("fallback.switch"))
						}
					/>
				) : undefined
			}
			id="settings-models-fallback"
			title={t("fallback.title")}
		>
			{!enabled ? (
				enableNotice(
					MODEL_FALLBACK_PATH,
					"data-fallback-turn-on",
					"fallback.off",
					"fallback.turnOn",
					"fallback.switch",
					"info",
				)
			) : (
				<>
					{retriesOff &&
						enableNotice(
							RETRY_ENABLED_PATH,
							"data-fallback-retry-on",
							"fallback.retryOff",
							"fallback.retryOn",
							"fallback.retryOn",
							"warning",
						)}
					{onEntry && (
						<SettingsRow id="fallback-trigger" label={t("fallback.trigger")}>
							<ChoiceCards
								aria-label={t("fallback.trigger")}
								className="grid-cols-1 @2xl:grid-cols-3"
								disabled={busy}
								onChange={next =>
									void commit(FALLBACK_ON_PATH, next, effective => effective === next, t("fallback.trigger"))
								}
								optionAttr="data-fallback-trigger"
								options={FALLBACK_TRIGGERS.map(value => ({
									value,
									title: t(`fallback.trigger.${value}`),
									hint: t(`fallback.trigger.${value}.hint`),
								}))}
								value={trigger}
							/>
							<p className="mt-1 text-sc-md break-keep text-(--sc-text-muted)">
								{t("fallback.trigger.noCredential")}
								{triggerSource &&
									` ${t("fallback.otherLayer", { source: t(`settings.source.${triggerSource}`) })}`}
							</p>
						</SettingsRow>
					)}
					<div className="divide-y divide-(--sc-line)" data-fallback-rows="">
						{rows.map(({ key, chain }) => {
							const kind = selectorKind(key);
							const isDraft = !Object.hasOwn(chains, key);
							const editable =
								isDraft || (Object.hasOwn(globalLayer, key) && sameJson(globalLayer[key], chains[key]));
							const source = editable ? undefined : (otherLayer(provenance?.layers) ?? "project");
							const label = keyText(key);
							const applies = used.filter(model => winners.get(model.selector) === key);
							const follows =
								kind.kind === "provider" || kind.kind === "role"
									? used.filter(model => {
											const winner = winners.get(model.selector);
											return (
												winner && winner !== key && keyCovers(context, key, model.selector, model.roles[0])
											);
										})
									: [];
							return (
								<div data-fallback-row={key} key={key}>
									<SettingsRow
										compactControl
										control={
											(editable || chain === null) && (
												<IconButton
													disabled={busy}
													icon={<Trash2 />}
													label={t("fallback.removeRow", { row: label })}
													onClick={() => removeRow(key)}
													size="sm"
												/>
											)
										}
										id={`fallback-row-${key}`}
										label={
											kind.kind === "verbatim" ? (
												<span className="font-mono text-sc-sm" title={key}>
													{key}
												</span>
											) : (
												<span title={key}>{label}</span>
											)
										}
									>
										{chain === null ? (
											<p className="text-sc-md text-(--sc-danger)">{t("fallback.unreadable")}</p>
										) : (
											<>
												{chain.length > 0 ? (
													<ol
														aria-label={t("fallback.chain", { row: label })}
														className="flex flex-col gap-0.5"
														data-fallback-chain=""
													>
														{chain.map((entry, index) => {
															const text = entryText(entry);
															const problem = entryProblem(entry);
															const entryProvider = providerOf(entry);
															return (
																<li
																	className="flex min-h-(--sc-control-sm) min-w-0 items-center gap-2"
																	data-fallback-entry={entry}
																	key={`${index}:${entry}`}
																>
																	<span
																		aria-label={t("fallback.position", { n: index + 1 })}
																		className="w-4 shrink-0 text-right text-sc-xs tabular-nums text-(--sc-text-muted)"
																	>
																		{index + 1}
																	</span>
																	{entryProvider && (
																		<ProviderMark
																			className="size-4 shrink-0"
																			provider={{ id: entryProvider, name: entryProvider }}
																		/>
																	)}
																	<span
																		className={
																			selectorKind(entry).kind === "verbatim"
																				? "min-w-0 truncate font-mono text-sc-sm"
																				: "min-w-0 truncate text-sc-sm text-(--sc-text)"
																		}
																		title={entry}
																	>
																		{text}
																	</span>
																	{problem && (
																		<Badge data-fallback-problem="" dot size="xs" variant="warning">
																			{problem}
																		</Badge>
																	)}
																	{editable && (
																		<OrderedItemControls
																			className="ml-auto gap-1"
																			containerAttrs={{ "data-fallback-actions": "" }}
																			disabled={busy}
																			index={index}
																			length={chain.length}
																			moveDownLabel={t("fallback.moveDown", { model: text })}
																			moveUpLabel={t("fallback.moveUp", { model: text })}
																			onMoveDown={() =>
																				void setChain(key, moveEntry(chain, index, 1))
																			}
																			onMoveUp={() =>
																				void setChain(key, moveEntry(chain, index, -1))
																			}
																			onRemove={() => void setChain(key, removeEntry(chain, index))}
																			removeLabel={t("fallback.removeEntry", { model: text })}
																		/>
																	)}
																</li>
															);
														})}
													</ol>
												) : (
													<p className="text-sc-md text-(--sc-text-muted)">
														{t(isDraft ? "fallback.draft" : "fallback.noEntries")}
													</p>
												)}
												{editable && (
													<div className="mt-1 w-full max-w-xs" data-fallback-add-entry="">
														<ModelValueSelect
															ariaLabel={t("fallback.addEntryFor", { row: label })}
															clearable={false}
															disabled={busy}
															groups={pickerGroups(new Set([key, ...chain]), false)}
															onCommit={next => next && void setChain(key, [...chain, next])}
															placeholder={t("fallback.addEntry")}
															value=""
														/>
													</div>
												)}
											</>
										)}
										{(applies.length > 0 || follows.length > 0 || source) && (
											<div className="mt-1 space-y-0.5 text-sc-xs break-keep text-(--sc-text-muted)">
												{applies.length > 0 && (
													<p data-fallback-applies="">
														{t("fallback.appliesTo", {
															models: applies
																.map(
																	m =>
																		`${modelName(m.selector)} (${m.roles.map(roleName).join(", ")})`,
																)
																.join(", "),
														})}
													</p>
												)}
												{follows.map(model => {
													const winner = winners.get(model.selector) ?? "";
													return (
														<p data-fallback-follows={model.selector} key={model.selector}>
															{winner === model.selector
																? t("fallback.followsOwn", { model: modelName(model.selector) })
																: t("fallback.follows", {
																		model: modelName(model.selector),
																		row: keyText(winner),
																	})}
														</p>
													);
												})}
												{source && (
													<p data-fallback-source={source}>
														{t("fallback.otherLayer", { source: t(`settings.source.${source}`) })}
													</p>
												)}
											</div>
										)}
									</SettingsRow>
								</div>
							);
						})}
						{rows.length === 0 && <EmptyState icon={<Shuffle />} size="row" title={t("fallback.empty")} />}
					</div>
					<SettingsRow
						control={
							<ModelValueSelect
								ariaLabel={t("fallback.addRow")}
								clearable={false}
								disabled={busy}
								groups={pickerGroups(new Set(rows.map(row => row.key)), true)}
								onCommit={next => next && setDraft(next)}
								placeholder={t("fallback.addRowPlaceholder")}
								value=""
							/>
						}
						id="fallback-add-row"
						label={t("fallback.addRow")}
					/>
				</>
			)}
		</SettingsSection>
	);
}
