import { Braces, FileText, Network, Plus, RefreshCw, Search, Webhook } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import type {
	AvailableCommand,
	RpcContextFileInfo,
	RpcContextFilesResult,
	RpcHookInfo,
	RpcHooksResult,
	RpcMcpServerInfo,
	RpcMcpServersResult,
	RpcResponse,
} from "../../../shared/rpc-types";
import { shortenPath } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { type TabRpc as SessionRpc, useTabRpc as useSessionRpc } from "../../lib/tab-rpc";
import { toast, toastError } from "../../stores/toast";
import {
	Badge,
	type BadgeVariant,
	Button,
	ConfirmDialog,
	EmptyState,
	IconButton,
	SectionLabel,
	Spinner,
	type TabItem,
	Tabs,
} from "../common";
import { McpCatalog } from "../panels/mcp/McpCatalog";
import { type McpTestView, summarizeMcpTestData } from "../panels/mcp/McpFeedback";
import { type McpCardAction, type McpReauthPhase, McpServerCard } from "../panels/mcp/McpServerCard";
import { McpServerWizard } from "../panels/mcp/McpServerWizard";
import { AgentControlRow } from "./AgentControlRow";
import { PluginsSection } from "./PluginsSection";
import { SettingsRow, SettingsSwitchRow } from "./SettingsLayout";
import { SkillsTab } from "./SkillsTab";
import type { ExtensionsTab, PluginsTab } from "./settings-catalog";
import {
	groupByKey,
	HAIRLINE_LIST,
	RpcSkeleton,
	SettingsErrorBanner,
	type TabRpcResource,
	useConfirm,
	useRowMutation,
	useTabRpcResource,
} from "./shared";

type ListTab = Exclude<ExtensionsTab, "skills">;
type LazyRpc<T> = TabRpcResource<T>;

export interface ExtensionsSectionProps {
	tab: ExtensionsTab | PluginsTab;
	onTabChange: (tab: ExtensionsTab | PluginsTab) => void;
	query: string;
}

const fetchHooks = (rpc: SessionRpc) => rpc.getHooks();
const pickHooks = (data: unknown): RpcHookInfo[] => (data as RpcHooksResult | undefined)?.hooks ?? [];
const fetchContextFiles = (rpc: SessionRpc) => rpc.getContextFiles();
const pickContextFiles = (data: unknown): RpcContextFileInfo[] =>
	(data as RpcContextFilesResult | undefined)?.files ?? [];
const fetchMcpServers = (rpc: SessionRpc) => rpc.getMcpServers();
const pickMcpServers = (data: unknown): RpcMcpServerInfo[] => (data as RpcMcpServersResult | undefined)?.servers ?? [];
const fetchCommands = (rpc: SessionRpc) => rpc.getAvailableCommands();
const pickCommands = (data: unknown): AvailableCommand[] =>
	((data as { commands?: AvailableCommand[] } | undefined)?.commands ?? []).filter(isCustomCommand);

const useLazyRpc = <T,>(
	active: boolean,
	fetcher: (rpc: SessionRpc) => Promise<RpcResponse>,
	pick: (data: unknown) => T,
) => useTabRpcResource({ active, fetcher, pick, notConnectedKey: "extPanel.notConnected" });

export function filterList<T>(items: T[] | null, query: string, fields: (item: T) => string[]): T[] {
	if (!items) return [];
	const q = query.trim().toLowerCase();
	return q ? items.filter(item => fields(item).some(field => field.toLowerCase().includes(q))) : items;
}

export function hookPhase(event: string): string {
	const sep = event.indexOf(":");
	return sep === -1 ? event : event.slice(0, sep);
}

export function hookTool(event: string): string {
	const sep = event.indexOf(":");
	return sep === -1 ? "" : event.slice(sep + 1);
}

export function groupHooksByTool(hooks: RpcHookInfo[]): Array<[string, RpcHookInfo[]]> {
	return groupByKey(hooks, hook => hookTool(hook.event) || "*");
}

export function isCustomCommand(command: AvailableCommand): boolean {
	return command.source !== "builtin";
}

const KNOWN_COMMAND_SOURCES = new Set(["custom", "extension", "file", "mcp_prompt", "other", "skill"]);

export function groupCommandsBySource(commands: AvailableCommand[]): Array<[string, AvailableCommand[]]> {
	return groupByKey(commands, command => command.source ?? "other");
}

function omitKey<T>(record: Readonly<Record<string, T>>, key: string): Readonly<Record<string, T>> {
	if (!(key in record)) return record;
	const { [key]: _, ...rest } = record;
	return rest;
}

function pruneRecord<T>(record: Readonly<Record<string, T>>, keep: ReadonlySet<string>): Readonly<Record<string, T>> {
	const stale = Object.keys(record).filter(k => !keep.has(k));
	if (stale.length === 0) return record;
	const rest = { ...record };
	for (const k of stale) delete rest[k];
	return rest;
}

const TAB_ICON: Record<ListTab, ReactNode> = {
	mcp: <Network />,
	hooks: <Webhook />,
	contextFiles: <FileText />,
	commands: <Braces />,
};

function ListFrame(p: {
	tabId: ListTab;
	rpc: LazyRpc<unknown[]>;
	query: string;
	visible: number;
	actions?: ReactNode;
	emptyAction?: ReactNode;
	children: ReactNode;
}) {
	const t = useT();
	const trimmed = p.query.trim();
	const loaded = p.rpc.data !== null;
	const total = p.rpc.data?.length ?? 0;
	const empty = loaded && total === 0;
	const countText =
		loaded && !empty && trimmed ? t(`extPanel.countFiltered.${p.tabId}`, { shown: p.visible, total }) : null;
	const errorBanner = p.rpc.error ? (
		<SettingsErrorBanner
			error={p.rpc.error}
			onRetry={() => void p.rpc.refresh()}
			retryDisabled={!p.rpc.ready}
			retryDisabledReason={!p.rpc.ready ? t("extPanel.notConnected") : undefined}
			title={t("extPanel.loadFailed")}
		/>
	) : null;

	const body = !loaded ? (
		p.rpc.loading ? (
			<RpcSkeleton />
		) : (
			errorBanner
		)
	) : total === 0 ? (
		<EmptyState actions={p.emptyAction} icon={TAB_ICON[p.tabId]} size="row" title={t(`extPanel.empty.${p.tabId}`)} />
	) : p.visible === 0 ? (
		<EmptyState icon={<Search />} size="sm" title={t("extPanel.noMatch", { query: trimmed })} />
	) : (
		p.children
	);

	return (
		<div className="flex flex-col gap-2">
			<div className="flex flex-wrap items-center gap-x-3 gap-y-1">
				{countText && <span className="text-sc-xs tabular-nums text-(--sc-text-muted)">{countText}</span>}
				<div className="ml-auto flex shrink-0 items-center gap-2">
					{empty && p.emptyAction ? null : p.actions}
					<IconButton
						disabled={!p.rpc.ready}
						icon={<RefreshCw />}
						label={!p.rpc.ready ? t("extPanel.notConnected") : t("common.refresh")}
						loading={p.rpc.loading}
						onClick={() => void p.rpc.refresh()}
						size="sm"
					/>
				</div>
			</div>
			{loaded && errorBanner}
			{body}
			<p className="text-sc-md text-(--sc-text-muted)">{t(`extPanel.footer.${p.tabId}`)}</p>
		</div>
	);
}

function RowGroup({ label, count, children }: { label: ReactNode; count: number; children: ReactNode }) {
	return (
		<section className="flex flex-col">
			<SectionLabel className="pb-1" count={count}>
				{label}
			</SectionLabel>
			<div className={HAIRLINE_LIST}>{children}</div>
		</section>
	);
}

function SwitchListTab<T extends { id: string; name: string; enabled: boolean }>(p: {
	tabId: "hooks" | "contextFiles";
	rpc: LazyRpc<T[]>;
	query: string;
	fields: (item: T) => string[];
	group: (items: T[]) => ReadonlyArray<readonly [string, ReactNode, readonly T[]]>;
	badge: (item: T) => ReactNode;
	description: (item: T) => ReactNode;
	rowAttrs?: (item: T) => Record<string, string | undefined>;
	toggle: (rpc: SessionRpc, id: string, next: boolean) => Promise<RpcResponse>;
	errorKey: string;
}) {
	const tabRpc = useSessionRpc();
	const t = useT();
	const mutation = useRowMutation(p.rpc.refresh, p.rpc.ready);
	const { groups, visibleCount } = useMemo(() => {
		const visible = filterList(p.rpc.data, p.query, p.fields);
		return { groups: p.group(visible), visibleCount: visible.length };
	}, [p.rpc.data, p.query, p.fields, p.group]);
	return (
		<ListFrame query={p.query} rpc={p.rpc} tabId={p.tabId} visible={visibleCount}>
			<div className="flex flex-col gap-5">
				{groups.map(([key, label, items]) =>
					items.length === 0 ? null : (
						<RowGroup count={items.length} key={key} label={label}>
							{items.map(item => (
								<SettingsSwitchRow
									{...p.rowAttrs?.(item)}
									badge={p.badge(item)}
									checked={mutation.effective(item.id, item.enabled)}
									description={p.description(item)}
									disabled={mutation.busyKey !== null || !p.rpc.ready}
									extra={mutation.busyKey === item.id ? <Spinner size="sm" spin /> : undefined}
									key={item.id}
									label={<span className="font-mono">{item.name}</span>}
									onCheckedChange={next =>
										void mutation.run(item.id, next, () => p.toggle(tabRpc, item.id, next), t(p.errorKey))
									}
								/>
							))}
						</RowGroup>
					),
				)}
			</div>
		</ListFrame>
	);
}

const HOOK_FIELDS = (hook: RpcHookInfo) => [hook.name, hook.event, hook.source];
const GROUP_HOOKS = (visible: RpcHookInfo[]) =>
	groupHooksByTool(visible).map(([tool, hooks]) => [tool, tool, hooks] as const);
const CONTEXT_FIELDS = (file: RpcContextFileInfo) => [file.name, ...file.files.map(entry => entry.path)];

function HooksTab({ rpc, query }: { rpc: LazyRpc<RpcHookInfo[]>; query: string }) {
	return (
		<SwitchListTab
			badge={hook => {
				const phase = hookPhase(hook.event);
				const eventVariant: BadgeVariant = phase === "pre" ? "info" : phase === "post" ? "warning" : "default";
				return (
					<>
						<Badge variant={eventVariant}>{hook.event}</Badge>
						<Badge variant="muted">{hook.source}</Badge>
					</>
				);
			}}
			description={hook => (
				<span className="block truncate font-mono text-sc-xs" title={hook.path}>
					{shortenPath(hook.path)}
				</span>
			)}
			errorKey="extPanel.hookToggleFailed"
			fields={HOOK_FIELDS}
			group={GROUP_HOOKS}
			query={query}
			rpc={rpc}
			tabId="hooks"
			toggle={(tabRpc, id, next) => tabRpc.setHookEnabled(id, next)}
		/>
	);
}

function ContextFilesTab({ rpc, query }: { rpc: LazyRpc<RpcContextFileInfo[]>; query: string }) {
	const t = useT();
	const group = useMemo(
		() => (visible: RpcContextFileInfo[]) =>
			(["project", "user"] as const).map(
				level =>
					[
						level,
						t(`extPanel.contextFiles.level.${level}`),
						visible.filter(file => file.level === level),
					] as const,
			),
		[t],
	);
	return (
		<SwitchListTab
			badge={file =>
				[...new Set(file.files.map(entry => entry.provider))].map(provider => (
					<Badge key={provider} variant="muted">
						{provider}
					</Badge>
				))
			}
			description={file => (
				<span className="flex flex-col">
					{file.files.map(entry => (
						<span className="block truncate font-mono text-sc-xs" key={entry.path} title={entry.path}>
							{shortenPath(entry.path)}
						</span>
					))}
				</span>
			)}
			errorKey="extPanel.contextFileToggleFailed"
			fields={CONTEXT_FIELDS}
			group={group}
			query={query}
			rowAttrs={file => ({ "data-context-file": file.id })}
			rpc={rpc}
			tabId="contextFiles"
			toggle={(tabRpc, id, next) => tabRpc.setContextFileEnabled(id, next)}
		/>
	);
}

function McpTab({ rpc, query }: { rpc: LazyRpc<RpcMcpServerInfo[]>; query: string }) {
	const tabRpc = useSessionRpc();
	const t = useT();
	const mutation = useRowMutation(rpc.refresh, rpc.ready);
	const removeConfirm = useConfirm<RpcMcpServerInfo>();
	const [wizardOpen, setWizardOpen] = useState(false);
	const [editing, setEditing] = useState<RpcMcpServerInfo>();
	const closeWizard = () => {
		setEditing(undefined);
		setWizardOpen(false);
	};
	useEffect(() => {
		if (!rpc.ready || rpc.loading || !rpc.data?.some(s => s.enabled && s.status === "connecting")) return;
		const timer = setTimeout(() => void rpc.refresh(), 2500);
		return () => clearTimeout(timer);
	}, [rpc.ready, rpc.loading, rpc.data, rpc.refresh]);

	const [tests, setTests] = useState<Readonly<Record<string, { testing: boolean; view: McpTestView | null }>>>({});
	const [reauths, setReauths] = useState<Readonly<Record<string, McpReauthPhase>>>({});
	const reauthPhaseRef = useRef<Readonly<Record<string, McpReauthPhase>>>({});

	useEffect(() => {
		const names = new Set((rpc.data ?? []).map(s => s.name));
		const nextReauths = pruneRecord(reauthPhaseRef.current, names);
		if (nextReauths !== reauthPhaseRef.current) {
			reauthPhaseRef.current = nextReauths;
			setReauths(nextReauths);
		}
		setTests(prev => pruneRecord(prev, names));
	}, [rpc.data]);

	const visible = useMemo(
		() =>
			filterList(rpc.data ?? null, query, server => [
				server.name,
				server.transport,
				server.status,
				server.scope ?? "",
				server.command ?? "",
				server.url ?? "",
			]),
		[rpc.data, query],
	);

	const setReauthPhase = (name: string, phase: McpReauthPhase | null) => {
		reauthPhaseRef.current =
			phase === null ? omitKey(reauthPhaseRef.current, name) : { ...reauthPhaseRef.current, [name]: phase };
		setReauths(reauthPhaseRef.current);
	};

	const runTest = async (server: Pick<RpcMcpServerInfo, "name">) => {
		if (!rpc.ready) return;
		setTests(prev => ({ ...prev, [server.name]: { testing: true, view: null } }));
		let view: McpTestView;
		try {
			const res = await tabRpc.mcpTest({ name: server.name });
			view = res.success
				? summarizeMcpTestData(res.data, Number.POSITIVE_INFINITY)
				: { kind: "error", error: res.error };
		} catch (cause) {
			view = { kind: "error", error: cause instanceof Error ? cause.message : String(cause) };
		}
		setTests(prev => ({ ...prev, [server.name]: { testing: false, view } }));
		void rpc.refresh();
	};

	const runReauth = async (server: Pick<RpcMcpServerInfo, "name">) => {
		if (!rpc.ready) return;
		dismissTest(server.name);
		setReauthPhase(server.name, "running");
		try {
			const res = await tabRpc.mcpReauth(server.name);
			const cancelling = reauthPhaseRef.current[server.name] === "cancelling";
			if (!res.success) {
				if (cancelling) return;
				if (res.code === "oauth_busy") toast({ variant: "info", message: t("mcp.reauth.busy") });
				else toastError({ title: t("mcp.reauth.failed"), error: res });
				return;
			}
			const data = res.data as { ok?: boolean; error?: string } | undefined;
			if (data?.ok === false) {
				if (!cancelling) toastError({ title: t("mcp.reauth.failed"), error: data });
				return;
			}
			if (!cancelling) toast({ variant: "success", message: t("mcp.reauth.ok", { name: server.name }) });
			await rpc.refresh();
		} catch (cause) {
			if (reauthPhaseRef.current[server.name] !== "cancelling")
				toastError({ title: t("mcp.reauth.failed"), error: cause });
		} finally {
			setReauthPhase(server.name, null);
		}
	};

	const runReauthCancel = async (server: RpcMcpServerInfo) => {
		if (!rpc.ready) return;
		setReauthPhase(server.name, "cancelling");
		const fail = (error: unknown) => {
			toastError({ title: t("mcp.reauth.cancelFailed"), error });
			if (reauthPhaseRef.current[server.name] === "cancelling") setReauthPhase(server.name, "running");
		};
		try {
			const res = await tabRpc.mcpReauthCancel(server.name);
			if (!res.success) fail(res);
		} catch (cause) {
			fail(cause);
		}
	};

	const dismissTest = (name: string) => setTests(prev => omitKey(prev, name));

	const handleMenuAction = (server: RpcMcpServerInfo, action: McpCardAction) => {
		if (!rpc.ready) return;
		if (action === "edit") {
			setEditing(server);
			setWizardOpen(true);
			return;
		}
		if (action === "remove") return removeConfirm.ask(server);
		if (action === "test") return void runTest(server);
		if (action === "reauth") return void runReauth(server);
		dismissTest(server.name);
		const next = action === "reconnect" ? null : action === "enable" || action === "adopt";
		void mutation.run(
			server.name,
			next,
			async () => {
				const res = await tabRpc.mcpAction(server.name, action);
				if (res.success && (action === "adopt" || action === "enable")) {
					if (action === "adopt") toast({ variant: "success", message: t("mcp.adopt.ok", { name: server.name }) });
					void runTest(server);
				}
				return res;
			},
			t("extPanel.mcpActionFailed"),
		);
	};

	const handleConfirmRemove = () =>
		removeConfirm.confirm(server => {
			if (!rpc.ready) return;
			dismissTest(server.name);
			setReauthPhase(server.name, null);
			void mutation.run(
				server.name,
				null,
				() => tabRpc.mcpAction(server.name, "remove", server.scope),
				t("extPanel.mcpActionFailed"),
			);
		});

	const added = async (name: string, oauth = false) => {
		closeWizard();
		dismissTest(name);
		await rpc.refresh();
		if (editing && !editing.enabled) return;
		if (oauth) void runReauth({ name });
		else void runTest({ name });
	};
	const addButton = (
		<Button
			className="min-h-9"
			disabled={!rpc.ready}
			disabledReason={!rpc.ready ? t("extPanel.notConnected") : undefined}
			icon={<Plus />}
			onClick={() => setWizardOpen(true)}
			size="sm"
		>
			{t("mcp.add")}
		</Button>
	);

	return (
		<>
			<AgentControlRow query={query} />
			<section data-mcp-hub className="mt-2 min-w-0">
				<div className="flex flex-wrap items-center gap-2">
					<SectionLabel count={visible.length}>{t("mcp.hub.servers")}</SectionLabel>
					<span className="flex-1" />
					{addButton}
					<IconButton
						className="min-h-9 min-w-9"
						disabled={!rpc.ready}
						icon={<RefreshCw />}
						label={t("common.refresh")}
						loading={rpc.loading}
						onClick={() => void rpc.refresh()}
					/>
				</div>
				{rpc.error && (
					<SettingsErrorBanner
						error={rpc.error}
						onRetry={() => void rpc.refresh()}
						retryDisabled={!rpc.ready}
						title={t("extPanel.loadFailed")}
					/>
				)}
				{!rpc.loaded && rpc.loading && <RpcSkeleton />}
				{rpc.loaded && !visible.length && (
					<p className="py-2 text-sc-sm text-(--sc-text-muted)">
						{query.trim() ? t("extPanel.noMatch", { query }) : t("extPanel.empty.mcp")}
					</p>
				)}
				<div className={HAIRLINE_LIST}>
					{visible.map(server => (
						<McpServerCard
							busy={mutation.busyKey === server.name}
							disabled={mutation.busyKey !== null || !rpc.ready}
							enabled={mutation.effective(server.name, server.enabled)}
							key={server.name}
							onDismissTest={() => dismissTest(server.name)}
							onMenuAction={action => handleMenuAction(server, action)}
							onReauthCancel={() => void runReauthCancel(server)}
							reauth={reauths[server.name] ?? null}
							server={server}
							testing={tests[server.name]?.testing ?? false}
							testView={tests[server.name]?.view ?? null}
						/>
					))}
				</div>
			</section>
			<McpCatalog
				disabled={!rpc.ready || !rpc.loaded || mutation.busyKey !== null}
				servers={rpc.data ?? []}
				onAdded={added}
			/>
			<McpServerWizard
				editing={editing}
				onAdded={name => void added(name)}
				onClose={closeWizard}
				open={wizardOpen}
			/>
			<ConfirmDialog
				confirmLabel={t("extPanel.action.remove")}
				consequence={
					removeConfirm.target ? t("extPanel.mcp.removeConfirm", { name: removeConfirm.target.name }) : ""
				}
				onCancel={removeConfirm.cancel}
				onConfirm={handleConfirmRemove}
				open={removeConfirm.target !== null}
				title={t("extPanel.mcp.removeTitle")}
			/>
		</>
	);
}

function CommandRow({ command }: { command: AvailableCommand }) {
	return (
		<SettingsRow
			badge={
				<>
					{command.aliases && command.aliases.length > 0 && (
						<span className="font-mono text-sc-xs text-(--sc-text-muted)">
							{command.aliases.map(alias => `/${alias}`).join(", ")}
						</span>
					)}
					{command.input?.hint && (
						<code className="rounded-(--sc-radius-xs) bg-(--sc-selected) px-1.5 py-px font-mono text-sc-sm text-(--sc-text-secondary)">
							{command.input.hint}
						</code>
					)}
				</>
			}
			description={command.description ? <span className="line-clamp-2">{command.description}</span> : undefined}
			label={<span className="font-mono">/{command.name}</span>}
		/>
	);
}

function CommandsTab({ rpc, query }: { rpc: LazyRpc<AvailableCommand[]>; query: string }) {
	const t = useT();
	const { groups, visibleCount } = useMemo(() => {
		const visible = filterList(rpc.data, query, command => [
			command.name,
			command.description,
			command.source ?? "",
			...(command.aliases ?? []),
		]);
		return { groups: groupCommandsBySource(visible), visibleCount: visible.length };
	}, [rpc.data, query]);
	return (
		<ListFrame query={query} rpc={rpc} tabId="commands" visible={visibleCount}>
			<div className="flex flex-col gap-5">
				{groups.map(([source, commands]) => (
					<RowGroup
						count={commands.length}
						key={source}
						label={KNOWN_COMMAND_SOURCES.has(source) ? t(`extPanel.commands.source.${source}`) : source}
					>
						{commands.map(command => (
							<CommandRow command={command} key={`${source}:${command.name}`} />
						))}
					</RowGroup>
				))}
			</div>
		</ListFrame>
	);
}

export function ExtensionsSection({ tab, onTabChange, query }: ExtensionsSectionProps) {
	const t = useT();
	const hooks = useLazyRpc(tab === "hooks", fetchHooks, pickHooks);
	const contextFiles = useLazyRpc(tab === "contextFiles", fetchContextFiles, pickContextFiles);
	const mcp = useLazyRpc(tab === "mcp", fetchMcpServers, pickMcpServers);
	const commands = useLazyRpc(tab === "commands", fetchCommands, pickCommands);

	const tabs: TabItem[] = useMemo(
		() => [
			{ id: "skills", label: t("settings.skills.title") },
			{ id: "mcp", label: t("settings.extensions.mcp.title"), badge: mcp.data?.length || undefined },
			{ id: "hooks", label: t("extPanel.tabs.hooks"), badge: hooks.data?.length || undefined },
			{ id: "contextFiles", label: t("extPanel.tabs.contextFiles"), badge: contextFiles.data?.length || undefined },
			{ id: "commands", label: t("extPanel.tabs.commands"), badge: commands.data?.length || undefined },
			{ id: "plugins", label: t("invPanel.tabs.plugins") },
			{ id: "marketplaces", label: t("invPanel.tabs.marketplaces") },
			{ id: "templates", label: t("invPanel.tabs.templates") },
		],
		[t, hooks.data, contextFiles.data, mcp.data, commands.data],
	);
	const activeLabel = tabs.find(item => item.id === tab)?.label;
	const pluginsTab = tab === "plugins" || tab === "marketplaces" || tab === "templates" ? tab : null;
	const [pluginsOpened, setPluginsOpened] = useState(pluginsTab !== null);
	if (pluginsTab && !pluginsOpened) setPluginsOpened(true);

	return (
		<div className="flex flex-col gap-4">
			<Tabs
				activeId={tab}
				ariaLabel={t("extPanel.title")}
				onChange={id => onTabChange(id as ExtensionsTab | PluginsTab)}
				tabs={tabs}
			/>
			<div aria-label={activeLabel} role="tabpanel">
				{tab === "skills" && <SkillsTab query={query} />}
				{tab === "mcp" && <McpTab query={query} rpc={mcp} />}
				{tab === "hooks" && <HooksTab query={query} rpc={hooks} />}
				{tab === "contextFiles" && <ContextFilesTab query={query} rpc={contextFiles} />}
				{tab === "commands" && <CommandsTab query={query} rpc={commands} />}
				{pluginsOpened && <PluginsSection onTabChange={onTabChange} query={query} tab={pluginsTab} />}
			</div>
		</div>
	);
}
