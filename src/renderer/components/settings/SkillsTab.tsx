import { Plus, RefreshCw, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { classifySkillOrigin } from "../../../../resources/gui-bridge/stock-helper/extension-specs";
import type { RpcResponse, RpcSkillDetail, RpcSkillInfo, RpcSkillsResult } from "../../../shared/rpc-types";
import type {
	BuiltinSkill,
	HomeSkill,
	HubSkill,
	SkillHubCall,
	SkillInventory,
	SkillScope,
} from "../../../shared/skills-hub";
import { useTabPollKey } from "../../hooks/use-tab-poll";
import { shortenPath } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import { useSkillHub } from "../../lib/skills-hub";
import { type TabRpc, useTabRpc } from "../../lib/tab-rpc";
import { useSkillLabels } from "../../locales/skills-hub";
import { useModelStore } from "../../stores/model";
import { useFocusedTabDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import {
	AsyncSection,
	Badge,
	Button,
	Collapse,
	ConfirmDialog,
	DisclosureButton,
	EmptyState,
	IconButton,
	Input,
	SearchField,
	Select,
	Switch,
	Tabs,
	TextArea,
} from "../common";
import { DocumentMarkdown } from "../home-repo/DocumentMarkdown";
import { SkillCatalog } from "./SkillCatalog";
import { SkillVersions, skillRef } from "./SkillVersions";
import { useTabRoute } from "./shared";

type EditorState = { name: string; description: string; body: string };

async function rpcData<T>(call: Promise<RpcResponse>): Promise<T> {
	const response = await call;
	if (!response.success) throw Object.assign(new Error(response.error), { code: response.code });
	return response.data as T;
}

function bridgeDisconnected(reason: unknown) {
	if (typeof reason === "object" && reason && "code" in reason && reason.code === "bridge_disconnected") return true;
	return /bridge_disconnected|gui-bridge not connected/i.test(String(reason));
}

function ManagedEditor({
	close,
	save,
	busy,
}: {
	close: () => void;
	save: (editor: EditorState) => Promise<void>;
	busy: boolean;
}) {
	const t = useT();
	const l = useSkillLabels();
	const [editor, setEditor] = useState<EditorState>({ name: "", description: "", body: "# Instructions\n\n" });
	const patchEditor = (patch: Partial<EditorState>) => setEditor(current => ({ ...current, ...patch }));

	return (
		<div className="flex flex-col gap-4">
			<div className="flex items-start justify-between gap-3">
				<div className="flex items-center gap-2">
					<h3 className="text-sc-lg font-semibold text-(--sc-text)">{t("settings.skills.editor.create")}</h3>
					<Badge>{l.global}</Badge>
				</div>
				<IconButton icon={<X />} label={t("common.cancel")} onClick={() => close()} size="sm" />
			</div>
			<Input
				label={t("settings.skills.field.name")}
				mono
				onChange={e => patchEditor({ name: e.target.value })}
				placeholder="my-skill"
				spellCheck={false}
				value={editor.name}
			/>
			<Input
				label={t("settings.skills.field.description")}
				onChange={e => patchEditor({ description: e.target.value })}
				placeholder={t("settings.skills.field.descriptionPlaceholder")}
				value={editor.description}
			/>
			<TextArea
				className="min-h-64"
				label={t("settings.skills.field.body")}
				mono
				onChange={e => patchEditor({ body: e.target.value })}
				rows={14}
				spellCheck={false}
				value={editor.body}
			/>
			<div className="flex justify-end gap-2">
				<Button onClick={() => close()} size="sm" variant="ghost">
					{t("common.cancel")}
				</Button>
				<Button
					disabled={!editor.name.trim() || !editor.description.trim() || !editor.body.trim()}
					loading={busy}
					onClick={() => void save(editor)}
					size="sm"
					variant="primary"
				>
					{t("common.save")}
				</Button>
			</div>
		</div>
	);
}

function ReadOnlyDetail({
	skill,
	ask,
	rpc,
	onImport,
}: {
	skill: RpcSkillInfo | BuiltinSkill | HomeSkill;
	ask: SkillHubCall;
	rpc: TabRpc;
	onImport?: () => void;
}) {
	const t = useT();
	const [body, setBody] = useState<string>();
	const [error, setError] = useState<string | null>(null);
	const [attempt, retry] = useState(0);
	// biome-ignore lint/correctness/useExhaustiveDependencies: retry explicitly repeats this read
	useEffect(() => {
		let alive = true;
		setError(null);
		const read =
			"scope" in skill
				? ask({ action: "preview", scope: skill.scope, name: skill.name }).then(result => result.content)
				: rpcData<RpcSkillDetail>(rpc.getSkillDetail(skill.name)).then(result => result.body);
		void read
			.then(result => {
				if (alive) setBody(result);
			})
			.catch(cause => {
				if (alive) setError(String(cause));
			});
		return () => {
			alive = false;
		};
	}, [ask, rpc, skill, attempt]);
	return (
		<AsyncSection
			loading={body === undefined && !error}
			hasData={body !== undefined}
			error={error}
			onRetry={() => retry(n => n + 1)}
		>
			<div className="flex flex-wrap items-center gap-2 pb-2 text-sc-xs text-(--sc-text-muted)">
				<span className="min-w-0 flex-1 wrap-anywhere">{shortenPath(skill.location)}</span>
				{"hidden" in skill && skill.hidden && <Badge>{t("settings.skills.manualOnly")}</Badge>}
				{onImport && (
					<Button size="sm" onClick={onImport}>
						{t("import.import")}
					</Button>
				)}
			</div>
			{body && (
				<div className="max-h-72 overflow-y-auto wrap-anywhere text-sc-sm">
					{"scope" in skill && skill.scope === "home" ? (
						<DocumentMarkdown content={body} />
					) : (
						<MarkdownRenderer content={body} />
					)}
				</div>
			)}
		</AsyncSection>
	);
}
type Row = {
	key: string;
	name: string;
	scope: SkillScope | "home" | "builtin";
	enabled: boolean;
	tags: string[];
	native?: HubSkill;
	home?: HomeSkill;
	builtin?: BuiltinSkill;
	provider?: RpcSkillInfo;
	description: string;
};

export function combineSkills(
	native: HubSkill[],
	providers: RpcSkillInfo[],
	builtins?: BuiltinSkill[],
	home: HomeSkill[] = [],
): Row[] {
	const path = (s: string) =>
		s
			.replaceAll("\\", "/")
			.replace(/^\/\/\?\//, "")
			.toLowerCase();
	const hub = [...native, ...home, ...(builtins ?? [])];
	const owned = new Set(hub.map(s => path(s.location)));
	// A direct plugin install reports the pack at different paths. Local namesakes stay visible.
	const ponytail = new Set(builtins?.filter(s => s.pack === "ponytail").map(s => s.name));
	const rows: Row[] = hub.map(skill => {
		const row = {
			key: skill.location,
			name: skill.name,
			scope: skill.scope,
			enabled: skill.enabled,
			description: skill.description ?? "",
		};
		if (skill.scope === "builtin") return { ...row, builtin: skill, tags: [] };
		if (skill.scope === "home") return { ...row, home: skill, tags: [] };
		return { ...row, native: skill, tags: skill.tags.split(/[\s,[\]"']+/).filter(Boolean) };
	});
	for (const skill of providers) {
		const location = path(skill.location);
		if (owned.has(location)) continue;
		if (ponytail.has(skill.name) && classifySkillOrigin(skill.provider, undefined) === "plugin") continue;
		const pack = location.includes("/momo-builtin/") || location.includes("/builtin-skill-packs/");
		// A running session may still report a replaced or switched-off pack.
		if (pack && builtins !== undefined) continue;
		const builtin = skill.level === "native" || pack;
		rows.push({
			key: `${skill.location}:${skill.name}`,
			scope: builtin ? "builtin" : skill.level === "project" ? "project" : "global",
			name: skill.name,
			enabled: skill.enabled,
			provider: skill,
			description: skill.description,
			tags: [],
		});
	}
	return rows.sort(
		(a, b) => Number(!!b.native?.learned) - Number(!!a.native?.learned) || a.name.localeCompare(b.name),
	);
}

export function filterSkills(
	rows: Row[],
	query: string,
	scope: string,
	category = "all",
	search = "",
	bots: SkillInventory["bots"] = [],
) {
	return rows.filter(row => {
		const matched = scope === "all" || row.scope === scope || (scope === "learned" && row.native?.learned);
		if (!matched) return false;
		if (category.startsWith("tag:") && !row.tags.includes(category.slice(4))) return false;
		if (category === "managed" && !row.native && !row.provider?.managed) return false;
		if ((category === "enabled" && !row.enabled) || (category === "disabled" && row.enabled)) return false;
		const text = [
			row.name,
			row.description,
			row.builtin?.pack,
			...row.tags,
			row.provider?.providerName,
			row.provider?.source,
			row.provider?.provider,
			bots.find(b => b.id === row.native?.bot)?.name,
		]
			.join(" ")
			.toLocaleLowerCase();
		return [query, search].every(q => text.includes(q.trim().toLocaleLowerCase()));
	});
}

export function SkillsTab({ query }: { query: string }) {
	const { routeKey } = useTabRoute();
	const device = useFocusedTabDevice() ?? null;
	return <SkillHub key={JSON.stringify([routeKey, device])} device={device} query={query} />;
}

function SkillHub({ query, device }: { query: string; device: string | null }) {
	const t = useT();
	const l = useSkillLabels();
	const rpc = useTabRpc();
	const { ready } = useTabRoute();
	const tabKey = useTabPollKey();
	const backend = useTabsStore(state => state.tabs.find(tab => tab.id === tabKey)?.backend?.kind);
	const nativeBackend = useModelStore(state => state.nativeBackend);
	const bridgeReady = ready && (backend ? backend === "omp" : !nativeBackend);
	const cwd = useSessionStore(s => s.cwd) ?? undefined;
	const ask = useSkillHub(device, cwd);
	const [inventory, setInventory] = useState<SkillInventory>();
	const [providers, setProviders] = useState<RpcSkillInfo[]>();
	const canManage = !!inventory;
	const [error, setError] = useState<string | null>(null);
	const [busy, setBusy] = useState(false);
	const [loading, setLoading] = useState(true);
	const [page, setPage] = useState("installed");
	const [search, setSearch] = useState("");
	const [scope, setScope] = useState("all");
	const [category, setCategory] = useState("all");
	const [open, setOpen] = useState<string | null>(null);
	const [creating, setCreating] = useState(false);
	const [deleting, setDeleting] = useState<HubSkill | null>(null);
	const [importPath, setImportPath] = useState("");
	const generation = useRef(0);
	const refresh = useCallback(async () => {
		const read = ++generation.current;
		setLoading(true);
		setError(null);
		const loadHub = async () => {
			const result = window.omp.bots && (await ask({ action: "list" }));
			const hub = Array.isArray(result?.catalog) ? result : undefined;
			// Pack rows and previews are ready even if provider discovery is slow.
			if (read === generation.current) setInventory(hub);
			return hub;
		};
		const [hub, stock] = await Promise.allSettled([
			loadHub(),
			bridgeReady ? rpcData<RpcSkillsResult>(rpc.getSkills()) : undefined,
		]);
		if (read !== generation.current) return;
		setProviders(stock.status === "fulfilled" ? stock.value?.skills : undefined);
		if (hub.status === "rejected") setError(String(hub.reason));
		else if (stock.status === "rejected" && (!hub.value || !bridgeDisconnected(stock.reason))) {
			setError(String(stock.reason));
		} else if (hub.value?.unavailable?.length) setError(l.partial);
		setLoading(false);
	}, [ask, bridgeReady, rpc.getSkills, l.partial]);
	useEffect(() => {
		void refresh();
		return () => {
			generation.current++;
		};
	}, [refresh]);
	const rows = useMemo(
		() =>
			combineSkills(
				inventory?.skills ?? [],
				bridgeReady ? (providers ?? []) : [],
				inventory?.builtins,
				inventory?.home,
			),
		[inventory, providers, bridgeReady],
	);
	const tags = Array.from(new Set(rows.flatMap(row => row.tags))).sort();
	const visible = filterSkills(rows, query, scope, category, search, inventory?.bots);
	async function mutate(call: () => Promise<unknown>, title: string, message?: string) {
		if (busy) return;
		setBusy(true);
		try {
			await call();
			setDeleting(null);
			setCreating(false);
			await refresh();
			if (message) toast({ variant: "success", message });
		} catch (error) {
			toastError({ title, error });
		} finally {
			setBusy(false);
		}
	}
	const save = (editor: EditorState) =>
		mutate(
			() => ask({ action: "create", scope: "global", ...editor }),
			t("settings.skills.saveFailed"),
			t("settings.skills.createSuccess"),
		);
	const remove = (skill: HubSkill) =>
		mutate(
			() => ask({ ...skillRef(skill), action: "delete" }),
			t("settings.skills.deleteFailed"),
			t("settings.skills.deleteSuccess"),
		);
	const pin = (skill: HubSkill, pinned: boolean) =>
		mutate(() => ask({ ...skillRef(skill), action: "pin", pinned }), t("settings.skills.toggleFailed"));
	const toggle = (skill: HubSkill, enabled: boolean) =>
		mutate(() => ask({ ...skillRef(skill), action: "toggle", enabled }), t("settings.skills.toggleFailed"));
	return (
		<div
			data-skills-hub=""
			className="flex min-w-0 flex-col gap-3 text-(--sc-text) [&_button]:min-h-9 [&_button]:min-w-9 [&_input]:min-h-9 [&_select]:min-h-9"
		>
			<div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
				<Tabs
					activeId={page}
					onChange={id => {
						setImportPath("");
						setPage(id);
					}}
					variant="segmented"
					ariaLabel={t("settings.skills.title")}
					tabs={(["installed", "catalog", "external"] as const).map(id => ({
						id,
						label: l[id],
						disabled: id !== "installed" && !inventory,
					}))}
				/>
				{page === "installed" && (
					<div className="flex items-center gap-1">
						<IconButton
							icon={<RefreshCw />}
							label={t("settings.skills.refresh")}
							disabled={loading || busy}
							onClick={() => void refresh()}
						/>
						{canManage && (
							<Button
								size="sm"
								disabled={busy}
								icon={<Plus />}
								onClick={() => {
									setOpen(null);
									setCreating(true);
								}}
							>
								{t("settings.skills.new")}
							</Button>
						)}
					</div>
				)}
			</div>
			{page !== "installed" && inventory ? (
				<SkillCatalog
					key={page}
					external={page === "external"}
					initialSource={importPath}
					ask={ask}
					inventory={inventory}
					query={query}
					refresh={refresh}
					hasProject={!!cwd}
				/>
			) : (
				<>
					<div className="flex min-w-0 flex-wrap items-center gap-2">
						<div className="min-w-0 grow basis-40">
							<SearchField label={l.search} placeholder={l.search} value={search} onValueChange={setSearch} />
						</div>
						<Select
							aria-label={l.scope}
							value={scope}
							onChange={e => setScope(e.target.value)}
							options={(["all", "global", "project", "bot", "home", "builtin", "learned"] as const).map(
								value => ({
									value,
									label: l[value],
								}),
							)}
						/>
						<div className="min-w-0 max-w-full">
							<Select
								aria-label={l.category}
								value={category}
								onChange={e => setCategory(e.target.value)}
								options={[
									{ value: "all", label: l.category },
									...["enabled", "disabled", "managed"].map(value => ({
										value,
										label: t(`settings.skills.filter.${value}`),
									})),
									...tags.map(tag => ({ value: `tag:${tag}`, label: tag })),
								]}
							/>
						</div>
						<span className="text-sc-xs tabular-nums text-(--sc-text-muted)">
							{visible.length} / {rows.length}
						</span>
					</div>
					{creating && canManage && <ManagedEditor close={() => setCreating(false)} save={save} busy={busy} />}
					<AsyncSection loading={loading} hasData={rows.length > 0} error={error} onRetry={refresh}>
						{!visible.length && !(creating && canManage) ? (
							<EmptyState
								id="settings-skills-empty"
								title={t(rows.length ? "settings.skills.empty" : "settings.skills.none")}
								size="row"
							/>
						) : (
							<ul className="min-w-0 divide-y divide-(--sc-line)">
								{visible.map(row => {
									const skill = row.native;
									const readOnly = row.home ?? row.builtin ?? row.provider;
									const expanded = open === row.key;
									const source = skill?.bot
										? inventory?.bots.find(b => b.id === skill.bot)?.name
										: row.builtin?.pack;
									return (
										<li key={row.key} className="min-w-0" data-skill={row.name}>
											<div className="flex min-w-0 items-center gap-1 py-1">
												<DisclosureButton
													className="min-w-0 flex-1 py-1"
													open={expanded}
													onToggle={() => setOpen(expanded ? null : row.key)}
												>
													<span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
														<span className="min-w-0 wrap-anywhere text-sc-sm font-semibold">
															{row.name}
														</span>
														<Badge truncate>
															{source ? `${l[row.scope]} · ${source}` : l[row.scope]}
														</Badge>
														{row.provider?.managed && (
															<Badge variant="accent">{t("settings.skills.managed")}</Badge>
														)}
														{skill && (
															<>
																{skill.learned && <Badge variant="accent">{l.learned}</Badge>}
																{skill.pinned && <Badge>{l.pinned}</Badge>}
																{skill.stale && <Badge>{l.stale}</Badge>}
																{skill.archived && <Badge>{l.archived}</Badge>}
																<Badge variant="muted">v{skill.version}</Badge>
																<Badge variant={skill.uses ? "success" : "muted"}>
																	{skill.uses}
																	{l.uses} ·{" "}
																	{skill.successRate === null
																		? "—"
																		: `${Math.round(skill.successRate * 100)}%`}
																</Badge>
															</>
														)}
													</span>
												</DisclosureButton>
												{skill?.archived ? (
													<Button
														size="sm"
														variant="ghost"
														disabled={busy || loading}
														onClick={() => void toggle(skill, true)}
													>
														{l.rollback}
													</Button>
												) : skill ? (
													<Switch
														checked={row.enabled}
														disabled={busy || loading}
														label={row.name}
														onCheckedChange={enabled => void toggle(skill, enabled)}
													/>
												) : (
													<Badge>
														{t(row.enabled ? "settings.skills.enabled" : "settings.skills.disabled")}
													</Badge>
												)}
												{skill && (
													<IconButton
														icon={<Trash2 />}
														label={t("bots.learning.delete", { name: row.name })}
														disabled={busy || loading}
														onClick={() => setDeleting(skill)}
													/>
												)}
											</div>
											<Collapse open={expanded}>
												<div className="min-w-0 pb-3 pl-2">
													<p className="wrap-anywhere text-sc-sm text-(--sc-text-secondary)">
														{row.description}
													</p>
													{skill ? (
														<>
															{skill.duplicateOf && (
																<p className="wrap-anywhere text-sc-sm">
																	{l.mergeWith} <strong>{skill.duplicateOf}</strong>
																</p>
															)}
															{typeof skill.pinned === "boolean" && skill.generated && (
																<div className="flex items-center gap-2 text-sc-sm">
																	<Switch
																		size="sm"
																		label={l.pin}
																		checked={skill.pinned}
																		disabled={busy || loading}
																		onCheckedChange={pinned => void pin(skill, pinned)}
																	/>
																	{l.pin}
																</div>
															)}
															<SkillVersions
																key={skill.digest}
																skill={skill}
																ask={ask}
																refresh={refresh}
															/>
														</>
													) : (
														readOnly && (
															<ReadOnlyDetail
																skill={readOnly}
																ask={ask}
																rpc={rpc}
																onImport={
																	inventory && row.provider && row.scope !== "builtin"
																		? () => {
																				setImportPath(row.provider?.location ?? "");
																				setPage("external");
																			}
																		: undefined
																}
															/>
														)
													)}
												</div>
											</Collapse>
										</li>
									);
								})}
							</ul>
						)}
					</AsyncSection>
					<ConfirmDialog
						busy={busy}
						confirmLabel={t("common.delete")}
						consequence={t("settings.skills.deleteConfirm")}
						title={t("bots.learning.delete", { name: deleting?.name ?? "" })}
						open={!!deleting}
						onCancel={() => setDeleting(null)}
						onConfirm={() => {
							if (deleting) void remove(deleting);
						}}
					/>
				</>
			)}
		</div>
	);
}
