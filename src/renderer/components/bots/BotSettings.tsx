/**
 * A bot's settings (Orca's `settings-view/BotSettingsView.tsx` and `BotSettingsRoot.tsx:225-380`): one view the bot
 * page's Settings tab and Settings › Bots both show (FK-B49), with drill-in pages for its soul, its memory and paired
 * permissions. Escape on a page goes back.
 *
 * - Root: name, activity, folder, schedules, items, access, package and deletion.
 * - Soul and Memory (`BotSoulEditor.tsx`, `BotFileChangedNotice.tsx`, FK-B21, FS72, FS73, FK-B22): read or edit the
 *   file; saved on Save or ⌘S; a file changed on disk under an edit asks Keep mine or Use theirs; Memory lists its
 *   topic files and the archive.
 * - Paired device permissions: additional access to files, Home and group operations.
 *
 * - Connectors (`BotConnectors.tsx`, FS79): where people can ask the bot (its Slack app, GitHub repositories, Linear
 *   workspace, Google calendar) and who may. Sharing stays a local package file (`sharing/bot-package-archive.ts`);
 *   Orca Cloud's share links are not ported.
 */
import {
	BookOpen,
	Brain,
	ChevronLeft,
	ChevronRight,
	Copy,
	FileDown,
	FolderGit2,
	Laptop,
	type LucideIcon,
	Plug,
	Plus,
	Smile,
	Trash2,
	Users,
	X,
} from "lucide-react";
import { type ComponentProps, type ReactNode, startTransition, useEffect, useOptimistic, useState } from "react";
import type { BotAppearance } from "../../../shared/bot-avatar";
import { BOT_HOST_MCP_MAX, BOT_SKILL_PROJECTS_MAX } from "../../../shared/bot-limits";
import { type Bot, type BotFile, type BotsRequest, toBot } from "../../../shared/bots";
import { isDefaultBotFolder } from "../../../shared/momo-paths";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { MarkdownRenderer } from "../../lib/markdown";
import { openSettingsOf } from "../../lib/settings-device";
import { pickWorkspaceDirectory } from "../../lib/workspace-dirs";
import { type BotDraftFile, setBotFileDraft, unsavedBotFiles, useBotFileDrafts } from "../../stores/bot-file-drafts";
import { useBotsStore } from "../../stores/bots";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import {
	Banner,
	Button,
	Card,
	Checkbox,
	DisclosureButton,
	FieldLabel,
	IconButton,
	Input,
	ListRow,
	Modal,
	PathText,
	SectionLabel,
	SegmentedChoice,
	Select,
	SwitchField,
	TextEditor,
} from "../common";
import { copyBotPath, exportBot } from "./BotActionsMenu";
import { BotAppearancePicker } from "./BotAppearancePicker";
import { BotConnectorsSection } from "./BotConnectors";
import { BotDecisionTrace } from "./BotDecisionTrace";
import { BotLearning } from "./BotLearning";
import { useBotHostName } from "./BotOwner";
import { Automations, TidyUp } from "./BotSections";
import { useBotAccess } from "./bot-access";
import { RowIcon, toastFailure } from "./bot-kit";
import { openBotDialog, openBotHome } from "./bot-launch";
import { botPageKey, useBotFileRequest } from "./bot-page";

type Page = "learning" | "root" | "soul" | "memory" | "access";

const STALE_CHOICES = [0, 3, 7, 14, 30] as const;

export function BotSettings({
	bot,
	onDeleted,
	page: own = null,
}: {
	bot: Bot;
	onDeleted?: () => void;
	/** The bot's page these settings are a view of (`botPageKey`); absent in the side panel. */
	page?: string | null;
}) {
	const t = useT();
	const key = botPageKey(bot.id, bot.device);
	// Unsaved edits show again where they were left.
	const [page, setPage] = useState<Page>(() => {
		const [file] = unsavedBotFiles(key);
		return file ? (file === "SOUL.md" ? "soul" : "memory") : "root";
	});
	// A file asked for from the side panel's Identity rows opens here, once.
	const wanted = useBotFileRequest(state => (state.forPage === own ? state.filePage : null));
	useEffect(() => {
		if (!wanted) return;
		setPage(wanted);
		useBotFileRequest.setState({ filePage: null, forPage: null });
	}, [wanted]);
	const back = () => setPage("root");
	if (page === "learning")
		return (
			<div
				className="flex min-w-0 flex-col gap-5 p-4"
				data-bot-learning={bot.id}
				onKeyDown={event => {
					if (
						event.key === "Escape" &&
						!event.defaultPrevented &&
						event.currentTarget.contains(event.target as Node)
					)
						back();
				}}
			>
				<PageHead onBack={back} title={t("bots.learning.title")} />
				<BotLearning bot={bot} key={key} />
			</div>
		);
	if (page === "soul") return <BotFilePage bot={bot} file="SOUL.md" key={`${key}:soul`} onBack={back} />;
	if (page === "memory") return <BotFilePage bot={bot} file="MEMORY.md" key={`${key}:memory`} onBack={back} />;
	if (page === "access") return <BotAccessPage bot={bot} key={key} onBack={back} />;
	return <BotSettingsRoot bot={bot} key={key} onDeleted={onDeleted} onPage={setPage} />;
}

/** `after` runs once the bot's computer kept the change. */
function useUpdate(bot: Bot, after?: () => Promise<void>) {
	const t = useT();
	const command = useBotsStore(s => s.command);
	return (change: Omit<Extract<BotsRequest, { action: "update" }>, "action" | "id" | "device">) =>
		command({ action: "update", ...toBot(bot), ...change })
			.then(after)
			.catch(toastFailure(t("bots.settings.saveFailed")));
}

/** A group of the settings under its label; `gap` parts its rows (a field group is roomier). */
function Group({
	label,
	gap = "gap-1",
	children,
	...props
}: { label: string; gap?: string; children: ReactNode } & Record<`data-${string}`, true>) {
	return (
		<section className={`flex flex-col ${gap}`} {...props}>
			<SectionLabel>{label}</SectionLabel>
			{children}
		</section>
	);
}

/** A settings row: its icon, its title, and a chevron where it opens a page of its own (`page`). */
function SettingsRow({
	icon,
	page = false,
	...props
}: { icon: LucideIcon; page?: boolean } & Omit<ComponentProps<typeof ListRow>, "leading" | "size" | "trailing">) {
	return (
		<ListRow
			{...props}
			leading={<RowIcon icon={icon} />}
			rowProps={page ? { ...props.rowProps, "data-bot-page-link": "" } : props.rowProps}
			size="sm"
			trailing={page ? <RowIcon className="text-(--sc-text-subtle)" icon={ChevronRight} /> : undefined}
		/>
	);
}

/**
 * Which of its computer's MCP servers the bot's chats may use: every one (the default), or only the names listed.
 * The core keeps it (`BotRecord.host_mcp`) and every live chat drops the rest before the change is answered.
 */
function BotHostMcp({ allowed, update }: { allowed: string[] | null; update: ReturnType<typeof useUpdate> }) {
	const t = useT();
	const [draft, setDraft] = useState("");
	const add = () => {
		const name = draft.trim();
		if (!name || allowed === null) return;
		if (!allowed.includes(name)) update({ hostMcp: [...allowed, name] });
		setDraft("");
	};
	return (
		<div className="flex flex-col gap-1" data-bot-host-mcp>
			<SwitchField
				checked={allowed === null}
				label={t("bots.settings.hostMcpAll")}
				onCheckedChange={all => update({ hostMcp: all ? null : [] })}
			/>
			{allowed !== null && (
				<>
					{allowed.length === 0 && (
						<p className="text-sc-md text-(--sc-text-muted)">{t("bots.settings.hostMcpNone")}</p>
					)}
					{allowed.map(name => (
						<SettingsRow
							actions={
								<IconButton
									icon={<X />}
									label={t("bots.settings.hostMcpRemove")}
									onClick={() => update({ hostMcp: allowed.filter(known => known !== name) })}
									size="sm"
								/>
							}
							icon={Plug}
							key={name}
							title={name}
						/>
					))}
					<div className="flex items-center gap-2">
						<Input
							aria-label={t("bots.settings.hostMcpName")}
							controlSize="sm"
							maxLength={80}
							onChange={event => setDraft(event.target.value)}
							onKeyDown={event => {
								if (event.key === "Enter" && !isImeKeyEvent(event)) add();
							}}
							placeholder={t("bots.settings.hostMcpName")}
							value={draft}
						/>
						<Button
							disabled={!draft.trim() || allowed.length >= BOT_HOST_MCP_MAX}
							icon={<Plus />}
							onClick={add}
							size="sm"
							variant="ghost"
						>
							{t("bots.settings.hostMcpAdd")}
						</Button>
					</div>
				</>
			)}
		</div>
	);
}

function BotSettingsRoot({
	bot,
	onDeleted,
	onPage,
}: {
	bot: Bot;
	onDeleted?: () => void;
	onPage: (page: Page) => void;
}) {
	const t = useT();
	const { access, failed, reload } = useBotAccess(bot);
	const update = useUpdate(bot, reload);
	const [name, setName] = useState(bot.name);
	const [showPath, setShowPath] = useState(false);
	const defaultFolder = isDefaultBotFolder(bot.folder);
	const [appearance, preview] = useOptimistic(bot, (current, patch: Partial<BotAppearance>) => ({
		...current,
		...patch,
	}));
	const hostName = useBotHostName(bot.device);
	useEffect(() => setName(bot.name), [bot.name]);
	return (
		<div className="@container flex min-w-0 flex-col gap-5 p-4" data-bot-settings={bot.id}>
			{bot.paused && (
				<Banner
					actions={
						<Button onClick={() => update({ paused: false })} size="sm" variant="secondary">
							{t("bots.settings.resume")}
						</Button>
					}
					data-bot-paused-banner
					variant="warning"
				>
					{t("bots.row.paused")}
				</Banner>
			)}
			<Card className="w-full max-w-lg" padding="md">
				<BotAppearancePicker
					seed={bot.id}
					value={appearance}
					onChange={patch =>
						startTransition(async () => {
							preview(patch);
							await update(patch);
						})
					}
				>
					<div className="flex min-w-0 flex-1 flex-col gap-1">
						<Input
							aria-label={t("bots.settings.name")}
							controlSize="sm"
							maxLength={80}
							onBlur={() => {
								if (name.trim() && name.trim() !== bot.name) update({ name: name.trim() });
								else setName(bot.name);
							}}
							onChange={event => setName(event.target.value)}
							value={name}
						/>
						{bot.specialty && <p className="truncate text-sc-xs text-(--sc-text-muted)">{bot.specialty}</p>}
					</div>
				</BotAppearancePicker>
			</Card>

			<Group gap="gap-2" label={t("bots.settings.agent")}>
				<SwitchField
					checked={!bot.paused}
					label={t("bots.settings.active")}
					onCheckedChange={active => update({ paused: !active })}
				/>
				<div
					className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 gap-y-1 text-sc-sm @md:grid-cols-[auto_minmax(0,1fr)_auto]"
					data-bot-computer
				>
					<span className="flex items-center gap-2">
						<Laptop aria-hidden className="size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
						{bot.device ? hostName : t("bots.settings.thisComputer")}
					</span>
					<div className="col-span-full row-start-2 min-w-0 text-sc-xs text-(--sc-text-muted) @md:col-span-1 @md:col-start-2 @md:row-start-1">
						{defaultFolder && (
							<DisclosureButton
								className="min-h-7 hover:text-(--sc-text)"
								inline
								onToggle={() => setShowPath(open => !open)}
								open={showPath}
							>
								{t("bots.settings.folder")}
							</DisclosureButton>
						)}
						{(!defaultFolder || showPath) && <PathText path={bot.folder} />}
					</div>
					<Button
						className="col-start-2 row-start-1 @md:col-start-3"
						icon={<Copy />}
						onClick={() => copyBotPath(bot)}
						size="sm"
						variant="ghost"
					>
						{t("bots.menu.copyPath")}
					</Button>
				</div>
			</Group>

			<Automations bot={bot} />
			<Group gap="gap-2" label={t("bots.settings.items")}>
				<Select
					label={t("bots.settings.staleAfter")}
					onChange={event => {
						const days = Number(event.target.value);
						update({ staleDays: days > 0 ? days : null });
					}}
					options={STALE_CHOICES.map(days => ({
						value: String(days),
						label: days === 0 ? t("bots.settings.never") : t("bots.settings.days", { count: days }),
					}))}
					value={String(bot.staleDays ?? 0)}
				/>
			</Group>

			<Group label={t("bots.settings.soulMemory")}>
				<SettingsRow icon={Smile} onClick={() => onPage("soul")} page title={t("bots.settings.soul")} />
				<SettingsRow icon={Brain} onClick={() => onPage("memory")} page title={t("bots.settings.memory")} />
				<SettingsRow
					icon={BookOpen}
					onClick={() => onPage("learning")}
					page
					title={t("bots.learning.title")}
					buttonProps={{ "data-bot-learning-open": "" }}
				/>
				<TidyUp bot={bot} />
			</Group>

			<Group label={t("bots.settings.access")}>
				<SettingsRow
					icon={Users}
					meta={
						bot.allPaired
							? t("bots.access.allPaired")
							: bot.reach.length > 0
								? String(bot.reach.length)
								: t("bots.access.none")
					}
					onClick={() => onPage("access")}
					page
					title={t("bots.access.title")}
					buttonProps={{ "data-bot-access-open": "" }}
				/>
				<SettingsRow
					icon={BookOpen}
					onClick={() =>
						void openBotHome(bot)
							.then(tab => {
								if (tab) useUiStore.getState().openSettings("tools:skills");
							})
							.catch(() => {})
					}
					title={t("bots.settings.skills")}
				/>
				{access && (
					<div className="flex flex-col gap-1" data-bot-skill-projects>
						<FieldLabel>{t("bots.settings.skillProjects")}</FieldLabel>
						{access.skillProjects.map(project => (
							<SettingsRow
								actions={
									<IconButton
										icon={<X />}
										label={t("bots.settings.skillProjectRemove")}
										onClick={() =>
											update({
												skillProjects: access.skillProjects.filter(known => known !== project),
											})
										}
										size="sm"
									/>
								}
								icon={FolderGit2}
								key={project}
								title={<PathText path={project} />}
							/>
						))}
						<Button
							className="self-start"
							disabled={access.skillProjects.length >= BOT_SKILL_PROJECTS_MAX}
							icon={<Plus />}
							onClick={() =>
								void pickWorkspaceDirectory({ title: t("bots.settings.skillProjectAdd"), device: bot.device })
									.then(folder => {
										if (folder && !access.skillProjects.includes(folder))
											update({ skillProjects: [...access.skillProjects, folder] });
									})
									.catch(() => {})
							}
							size="sm"
							variant="ghost"
						>
							{t("bots.settings.skillProjectAdd")}
						</Button>
					</div>
				)}
				<SettingsRow
					icon={Plug}
					onClick={() => void openSettingsOf(bot.device, "tools:mcp").catch(() => {})}
					page
					title={t("bots.settings.mcp")}
				/>
				{access && <BotHostMcp allowed={access.hostMcp} update={update} />}
				{!access && failed && (
					<p className="text-sc-md text-(--sc-text-muted)" data-bot-access-unread>
						{t("bots.access.readFailed", { host: hostName })}
					</p>
				)}
			</Group>

			<Group label={t("bots.settings.package")}>
				<SettingsRow icon={FileDown} onClick={() => void exportBot(bot)} title={t("bots.settings.export")} />
			</Group>
			<BotConnectorsSection bot={bot} />
			{!bot.device && !webRuntime() && <BotDecisionTrace />}

			<Button
				className="self-start"
				icon={<Trash2 />}
				onClick={() => openBotDialog({ kind: "delete", bot, onDeleted })}
				variant="danger-soft"
			>
				{t("bots.menu.delete")}
			</Button>
		</div>
	);
}

function PageHead({ title, onBack }: { title: string; onBack: () => void }) {
	const t = useT();
	return (
		<div className="flex items-center gap-2">
			<Button icon={<ChevronLeft />} onClick={onBack} size="sm" variant="ghost">
				{t("bots.settings.back")}
			</Button>
			<h3 className="text-sc-md font-semibold text-(--sc-text)">{title}</h3>
		</div>
	);
}

/**
 * Its SOUL.md or MEMORY.md: read, edit and save; a file changed on disk under an edit is the owner's call. The edit is
 * kept in `stores/bot-file-drafts.ts` until it is saved, so leaving the page never loses it.
 */
function BotFilePage({ bot, file, onBack }: { bot: Bot; file: BotDraftFile; onBack: () => void }) {
	const t = useT();
	const key = botPageKey(bot.id, bot.device);
	const kept = useBotFileDrafts(s => s.drafts[key]?.[file]);
	const [loaded, setLoaded] = useState<BotFile | null>(null);
	const read = kept?.base ?? loaded;
	const draft = kept?.content ?? loaded?.content ?? "";
	const [mode, setMode] = useState<"read" | "edit">(kept ? "edit" : "read");
	const [conflict, setConflict] = useState<BotFile | null>(null);
	const [saving, setSaving] = useState<"saving" | "saved" | null>(null);
	const status = saving === "saving" ? "saving" : kept ? "unsaved" : saving;
	const [topic, setTopic] = useState<{ name: string; content: string } | null>(null);
	useEffect(() => {
		let live = true;
		window.omp.bots
			.file({ id: bot.id, device: bot.device ?? null, file })
			.then(found => {
				if (live) setLoaded(found);
			})
			.catch((error: unknown) => toastError({ title: t("bots.file.readFailed", { file }), error }));
		return () => {
			live = false;
		};
	}, [bot.id, bot.device, file, t]);
	const save = async (force = false) => {
		if (!read) return;
		setSaving("saving");
		try {
			const saved = await window.omp.bots.file({
				...toBot(bot),
				file,
				content: draft,
				expectedMtimeMs: read.mtimeMs,
				force,
			});
			if (saved.changed) {
				setConflict(saved);
				setSaving(null);
				return;
			}
			setLoaded(saved);
			// What was typed while it saved stays an edit, now of the saved file.
			const now = useBotFileDrafts.getState().drafts[key]?.[file];
			setBotFileDraft(key, file, now && now.content !== draft ? { base: saved, content: now.content } : null);
			setSaving("saved");
		} catch (error) {
			setSaving(null);
			toastError({ title: t("bots.file.saveFailed", { file }), error });
		}
	};
	const lines = draft.split("\n").length;
	const words = draft.split(/\s+/).filter(Boolean).length;
	return (
		<div
			className="flex flex-col gap-3 p-4"
			data-bot-file={file}
			onKeyDown={event => {
				if (event.key === "Escape" && status !== "unsaved") onBack();
			}}
		>
			<PageHead onBack={onBack} title={file === "SOUL.md" ? t("bots.settings.soul") : t("bots.settings.memory")} />
			<div className="flex items-center gap-2">
				<SegmentedChoice
					aria-label={t("bots.file.view")}
					onChange={setMode}
					optionAttr="data-bot-file-mode"
					options={[
						{ value: "read", label: t("bots.file.read") },
						{ value: "edit", label: t("bots.file.edit") },
					]}
					value={mode}
				/>
				<span className="text-sc-xs text-(--sc-text-muted)">{status ? t(`bots.file.status.${status}`) : null}</span>
				{mode === "edit" && (
					<Button
						className="ml-auto"
						disabled={!read || draft === read.content}
						onClick={() => void save()}
						size="sm"
						variant="primary"
					>
						{t("common.save")}
					</Button>
				)}
			</div>
			{conflict && (
				<Banner
					actions={
						<>
							<Button
								onClick={() => void save(true).then(() => setConflict(null))}
								size="sm"
								variant="secondary"
							>
								{t("bots.file.keepMine")}
							</Button>
							<Button
								onClick={() => {
									setLoaded(conflict);
									setBotFileDraft(key, file, null);
									setConflict(null);
									setSaving(null);
								}}
								size="sm"
								variant="ghost"
							>
								{t("bots.file.useTheirs")}
							</Button>
						</>
					}
					variant="warning"
				>
					{t("bots.file.changed", { file })}
				</Banner>
			)}
			{!read ? null : mode === "read" ? (
				<Card className="min-h-40" onDoubleClick={() => setMode("edit")} padding="md">
					{draft.trim() ? (
						<MarkdownRenderer content={draft} />
					) : (
						<p className="text-sc-sm text-(--sc-text-muted)">
							{file === "SOUL.md" ? t("bots.file.emptySoul") : t("bots.file.emptyMemory")}
						</p>
					)}
				</Card>
			) : (
				<TextEditor
					ariaLabel={file}
					autoFocus
					className="min-h-64"
					language="markdown"
					onChange={value => {
						if (read) setBotFileDraft(key, file, { base: read, content: value });
						setSaving(now => (now === "saved" ? null : now));
					}}
					onSave={() => void save()}
					value={draft}
				/>
			)}
			<p className="text-sc-md text-(--sc-text-muted)">{t("bots.file.count", { lines, words })}</p>
			{file === "MEMORY.md" && read && read.topics.length > 0 && (
				<section className="flex flex-col gap-1">
					<SectionLabel>{t("bots.file.topics")}</SectionLabel>
					{read.topics.map(name => (
						<ListRow
							key={name}
							onClick={() =>
								void window.omp.bots
									.file({ ...toBot(bot), file: `memory/${name}` })
									.then(found => setTopic({ name, content: found.content }))
									.catch(() => {})
							}
							size="sm"
							title={`memory/${name}`}
						/>
					))}
				</section>
			)}
			{topic && (
				<Modal onClose={() => setTopic(null)} open size="lg" title={`memory/${topic.name}`}>
					<MarkdownRenderer content={topic.content} />
				</Modal>
			)}
		</div>
	);
}

/** These grants cover protected resources. A paired computer can always send messages. */
function BotAccessPage({ bot, onBack }: { bot: Bot; onBack: () => void }) {
	const t = useT();
	const { access, failed, reload } = useBotAccess(bot);
	const update = useUpdate(bot, reload);
	const hostName = useBotHostName(bot.device);
	const peers = access?.peers ?? [];
	// An older bot nobody chose for yet: its own computer's window makes that first choice.
	const locked = (bot.device !== undefined || !!webRuntime()) && access?.undecided !== false;
	const allowed = bot.allPaired ? peers.map(peer => peer.deviceId) : bot.reach;
	const names = allowed.map(id => peers.find(peer => peer.deviceId === id)?.name ?? id);
	const toggle = (deviceId: string, on: boolean) =>
		update({ reach: on ? [...allowed, deviceId] : allowed.filter(known => known !== deviceId) });
	return (
		<div className="flex flex-col gap-3 p-4" data-bot-access>
			<PageHead onBack={onBack} title={t("bots.access.title")} />
			<Card data-bot-access-summary padding="md">
				<p className="text-sc-sm text-(--sc-text)">{t("bots.access.hint", { bot: bot.name })}</p>
				<p className="mt-2 text-sc-sm text-(--sc-text-muted)">
					{bot.allPaired
						? t("bots.access.allPaired")
						: names.length === 0
							? t("bots.access.none")
							: t("bots.access.summary", { devices: names.join(", ") })}
				</p>
				{(bot.allPaired || names.length > 0 || (!locked && access?.undecided)) && (
					<Button
						className="mt-2"
						disabled={locked}
						onClick={() => update({ reach: [] })}
						size="sm"
						variant="ghost"
					>
						{access?.undecided ? t("bots.access.keepNone") : t("bots.access.clear")}
					</Button>
				)}
			</Card>
			<SectionLabel>
				{bot.device ? t("bots.access.devicesOf", { host: hostName }) : t("bots.access.devices")}
			</SectionLabel>
			{locked && access?.undecided && (
				<Banner variant="neutral">
					{bot.device ? t("bots.access.undecided", { host: hostName }) : t("bots.access.undecidedHere")}
				</Banner>
			)}
			{!access ? (
				failed && (
					<p className="text-sc-sm text-(--sc-text-muted)">{t("bots.access.readFailed", { host: hostName })}</p>
				)
			) : peers.length === 0 ? (
				<p className="text-sc-sm text-(--sc-text-muted)">{t("bots.access.noDevices")}</p>
			) : (
				peers.map(peer => (
					<label data-check-label className="flex items-center gap-2 text-sc-sm" key={peer.deviceId}>
						<Checkbox
							checked={allowed.includes(peer.deviceId)}
							disabled={locked}
							onChange={event => toggle(peer.deviceId, event.target.checked)}
						/>
						<span>{peer.name}</span>
						{!peer.online && (
							<span className="text-sc-xs text-(--sc-text-muted)">{t("bots.access.offline")}</span>
						)}
					</label>
				))
			)}
		</div>
	);
}
