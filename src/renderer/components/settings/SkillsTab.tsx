import { Pencil, Plus, RefreshCw, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { RpcResponse, RpcSkillDetail, RpcSkillInfo, RpcSkillsResult } from "../../../shared/rpc-types";
import type { HubSkill, SkillInventory, SkillScope } from "../../../shared/skills-hub";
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
import { SkillCatalog } from "./SkillCatalog";
import { SkillVersions, skillRef } from "./SkillVersions";
import { useTabRoute } from "./shared";

type EditorState = { mode: "create" | "update"; name: string; description: string; body: string };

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
	initial,
	close,
	save,
	busy,
}: {
	initial: EditorState;
	close: () => void;
	save: (editor: EditorState) => Promise<void>;
	busy: boolean;
}) {
	const t = useT();
	const [editor, setEditor] = useState(initial);
	const patchEditor = (patch: Partial<EditorState>) => setEditor(current => ({ ...current, ...patch }));

	return (
		<div className="flex flex-col gap-4">
			<div className="flex items-start justify-between gap-3">
				<div>
					<h3 className="text-sc-lg font-semibold text-(--sc-text)">
						{t(`settings.skills.editor.${editor.mode}`)}
					</h3>
				</div>
				<IconButton icon={<X />} label={t("common.cancel")} onClick={() => close()} size="sm" />
			</div>
			<Input
				disabled={editor.mode === "update"}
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

function ProviderDetail({ skill, rpc, edit }: { skill: RpcSkillInfo; rpc: TabRpc; edit: (e: EditorState) => void }) {
	const t = useT();
	const [detail, setDetail] = useState<RpcSkillDetail>();
	const [error, setError] = useState<string | null>(null);
	const [attempt, retry] = useState(0);
	// biome-ignore lint/correctness/useExhaustiveDependencies: retry explicitly repeats this read
	useEffect(() => {
		let alive = true;
		setError(null);
		void rpcData<RpcSkillDetail>(rpc.getSkillDetail(skill.name))
			.then(result => {
				if (alive) setDetail(result);
			})
			.catch(cause => {
				if (alive) setError(String(cause));
			});
		return () => {
			alive = false;
		};
	}, [rpc, skill.name, attempt]);
	return (
		<AsyncSection loading={!detail && !error} hasData={!!detail} error={error} onRetry={() => retry(n => n + 1)}>
			<div className="flex flex-wrap items-center gap-2 pb-2 text-sc-xs text-(--sc-text-muted)">
				<span className="min-w-0 flex-1 wrap-anywhere">{shortenPath(skill.location)}</span>
				{skill.hidden && <Badge>{t("settings.skills.manualOnly")}</Badge>}
				{skill.managed && detail && (
					<Button
						size="sm"
						icon={<Pencil />}
						onClick={() =>
							edit({ mode: "update", name: skill.name, description: skill.description, body: detail.body })
						}
					>
						{t("common.edit")}
					</Button>
				)}
			</div>
			{detail && (
				<div className="max-h-72 overflow-y-auto wrap-anywhere text-sc-sm">
					<MarkdownRenderer content={detail.body} />
				</div>
			)}
		</AsyncSection>
	);
}
type Row = {
	key: string;
	name: string;
	scope: SkillScope | "builtin";
	enabled: boolean;
	tags: string[];
	native?: HubSkill;
	provider?: RpcSkillInfo;
	description: string;
};

export function combineSkills(native: HubSkill[], providers: RpcSkillInfo[]): Row[] {
	const path = (s: string) =>
		s
			.replaceAll("\\", "/")
			.replace(/^\/\/\?\//, "")
			.toLowerCase();
	const owned = new Set(native.map(s => path(s.location)));
	const rows: Row[] = native.map(skill => ({
		key: skill.location,
		name: skill.name,
		scope: skill.scope,
		enabled: skill.enabled,
		native: skill,
		tags: skill.tags.split(/[\s,[\]"']+/).filter(Boolean),
		description: skill.description ?? "",
	}));
	for (const skill of providers) {
		if (owned.has(path(skill.location))) continue;
		const builtin = skill.level === "native" || path(skill.location).includes("/momo-builtin/");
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
		if (category === "managed" && !row.provider?.managed) return false;
		if ((category === "enabled" && !row.enabled) || (category === "disabled" && row.enabled)) return false;
		const text = [
			row.name,
			row.description,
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
	const canManage = bridgeReady && providers !== undefined;
	const [error, setError] = useState<string | null>(null);
	const [busy, setBusy] = useState(false);
	const [loading, setLoading] = useState(true);
	const [page, setPage] = useState("installed");
	const [search, setSearch] = useState("");
	const [scope, setScope] = useState("all");
	const [category, setCategory] = useState("all");
	const [open, setOpen] = useState<string | null>(null);
	const [editor, setEditor] = useState<EditorState | null>(null);
	const [pendingDelete, setDeleting] = useState<Row | null>(null);
	const deleting = canManage || pendingDelete?.native ? pendingDelete : null;
	const generation = useRef(0);
	const refresh = useCallback(async () => {
		const read = ++generation.current;
		setLoading(true);
		setError(null);
		const loadHub = async () => {
			if (!window.omp.bots) return;
			const hub = await ask({ action: "list" });
			if (Array.isArray(hub?.catalog)) return hub;
		};
		const [hub, stock] = await Promise.allSettled([
			loadHub(),
			bridgeReady ? rpcData<RpcSkillsResult>(rpc.getSkills()) : undefined,
		]);
		if (read !== generation.current) return;
		if (hub.status === "fulfilled") setInventory(hub.value);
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
		() => combineSkills(inventory?.skills ?? [], canManage ? providers : []),
		[inventory, providers, canManage],
	);
	const tags = Array.from(new Set(rows.flatMap(row => row.tags))).sort();
	const visible = filterSkills(rows, query, scope, category, search, inventory?.bots);
	async function mutate(call: () => Promise<unknown>, title: string, message?: string) {
		if (busy) return;
		setBusy(true);
		try {
			await call();
			setDeleting(null);
			setEditor(null);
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
			() =>
				rpcData(
					rpc.manageSkill({
						action: editor.mode,
						name: editor.name,
						description: editor.description,
						body: editor.body,
					}),
				),
			t("settings.skills.saveFailed"),
			t(`settings.skills.${editor.mode}Success`),
		);
	const remove = (row: Row) =>
		mutate(
			() =>
				row.native
					? ask({ ...skillRef(row.native), action: "delete" })
					: rpcData(rpc.manageSkill({ action: "delete", name: row.name })),
			t("settings.skills.deleteFailed"),
			t("settings.skills.deleteSuccess"),
		);
	const toggle = (row: Row, enabled: boolean) =>
		mutate(
			() =>
				row.native
					? ask({ ...skillRef(row.native), action: "toggle", enabled })
					: rpcData(rpc.setSkillEnabled(row.name, enabled)),
			t("settings.skills.toggleFailed"),
		);
	return (
		<div
			data-skills-hub=""
			className="flex min-w-0 flex-col gap-3 text-(--sc-text) [&_button]:min-h-9 [&_button]:min-w-9 [&_input]:min-h-9 [&_select]:min-h-9"
		>
			<div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
				<Tabs
					activeId={page}
					onChange={setPage}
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
									setEditor({ mode: "create", name: "", description: "", body: "# Instructions\n\n" });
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
							options={(["all", "global", "project", "bot", "builtin", "learned"] as const).map(value => ({
								value,
								label: l[value],
							}))}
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
					{editor && canManage && (
						<ManagedEditor
							key={editor.mode + editor.name}
							initial={editor}
							close={() => setEditor(null)}
							save={save}
							busy={busy}
						/>
					)}
					<AsyncSection loading={loading} hasData={rows.length > 0} error={error} onRetry={refresh}>
						{!visible.length && !(editor && canManage) ? (
							<EmptyState
								id="settings-skills-empty"
								title={t(rows.length ? "settings.skills.empty" : "settings.skills.none")}
								size="row"
							/>
						) : (
							<ul className="min-w-0 divide-y divide-(--sc-line)">
								{visible.map(row => {
									const skill = row.native;
									const expanded = open === row.key;
									const bot = inventory?.bots.find(b => b.id === skill?.bot);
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
														<Badge truncate>{bot ? `${l.bot} · ${bot.name}` : l[row.scope]}</Badge>
														{row.provider?.managed && (
															<Badge variant="accent">{t("settings.skills.managed")}</Badge>
														)}
														{skill && (
															<>
																{skill.learned && <Badge variant="accent">{l.learned}</Badge>}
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
												<Switch
													checked={row.enabled}
													disabled={busy || loading}
													label={row.name}
													onCheckedChange={enabled => void toggle(row, enabled)}
												/>
												{(skill || row.provider?.managed) && (
													<IconButton
														icon={<Trash2 />}
														label={t("bots.learning.delete", { name: row.name })}
														disabled={busy || loading}
														onClick={() => setDeleting(row)}
													/>
												)}
											</div>
											<Collapse open={expanded}>
												<div className="min-w-0 pb-3 pl-2">
													<p className="wrap-anywhere text-sc-sm text-(--sc-text-secondary)">
														{row.description}
													</p>
													{skill ? (
														<SkillVersions key={skill.digest} skill={skill} ask={ask} refresh={refresh} />
													) : (
														row.provider && (
															<ProviderDetail skill={row.provider} rpc={rpc} edit={setEditor} />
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
