/**
 * A bot's settings (Orca's `settings-view/BotSettingsView.tsx` and `BotSettingsRoot.tsx:225-380`): one view the bot
 * page's Settings tab and Settings › Bots both show (FK-B49), with drill-in pages for its soul, its memory and who can
 * ask it. Escape on a page goes back.
 *
 * - Root: name, activity, folder, schedules, items, access, package, notifications and deletion.
 * - Soul and Memory (`BotSoulEditor.tsx`, `BotFileChangedNotice.tsx`, FK-B21, FS72, FS73, FK-B22): read or edit the
 *   file; saved on Save or ⌘S; a file changed on disk under an edit asks Keep mine or Use theirs; Memory lists its
 *   topic files and the archive.
 * - Who can ask (`BotPairedServersWhoCanAsk.tsx:1-201`, `BotAccessReach.tsx`, FK-B33): the devices paired with this
 *   computer whose agents may message the bot, and the summary of who can ask it.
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
import { type ComponentProps, type ReactNode, startTransition, useEffect, useId, useOptimistic, useState } from "react";
import type { BotAppearance } from "../../../shared/bot-avatar";
import { BOT_HOST_MCP_MAX, BOT_SKILL_PROJECTS_MAX, LOOK_EVERY, LOOK_FOCUS_MAX } from "../../../shared/bot-limits";
import { BOT_QUIET_KINDS, type Bot, type BotFile, type BotQuietKind, type BotsRequest } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { MarkdownRenderer } from "../../lib/markdown";
import { pickWorkspaceDirectory } from "../../lib/workspace-dirs";
import { useBotsStore } from "../../stores/bots";
import { useRemoteStore } from "../../stores/remote";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import {
	Banner,
	Button,
	Card,
	Checkbox,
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
	TextArea,
	TextEditor,
} from "../common";
import { copyBotPath, exportBot } from "./BotActionsMenu";
import { BotAppearancePicker } from "./BotAppearancePicker";
import { BotConnectorsSection } from "./BotConnectors";
import { BotLearning } from "./BotLearning";
import { Automations, TidyUp } from "./BotSections";
import { RowIcon, toastFailure } from "./bot-kit";
import { openBotDialog, openBotHome } from "./bot-launch";
import { botPageKey, useBotPage } from "./bot-page";

type Page = "learning" | "root" | "soul" | "memory" | "access";

const STALE_CHOICES = [0, 3, 7, 14, 30] as const;

export function BotSettings({ bot, onDeleted }: { bot: Bot; onDeleted?: () => void }) {
	const t = useT();
	const [page, setPage] = useState<Page>("root");
	// A file asked for from the side panel's Identity rows opens here, once.
	const wanted = useBotPage(state => state.filePage);
	useEffect(() => {
		if (!wanted) return;
		setPage(wanted);
		useBotPage.setState({ filePage: null });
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
				<BotLearning bot={bot} key={botPageKey(bot.id, bot.device)} />
			</div>
		);
	if (page === "soul") return <BotFilePage bot={bot} file="SOUL.md" onBack={back} />;
	if (page === "memory") return <BotFilePage bot={bot} file="MEMORY.md" onBack={back} />;
	if (page === "access") return <BotAccessPage bot={bot} onBack={back} />;
	return <BotSettingsRoot bot={bot} onDeleted={onDeleted} onPage={setPage} />;
}

function useUpdate(bot: Bot) {
	const t = useT();
	const command = useBotsStore(s => s.command);
	return (change: Omit<Extract<BotsRequest, { action: "update" }>, "action" | "id">) =>
		command({ action: "update", id: bot.id, ...change }).catch(toastFailure(t("bots.settings.saveFailed")));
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
			size="sm"
			trailing={page ? <RowIcon className="text-(--sc-text-subtle)" icon={ChevronRight} /> : undefined}
		/>
	);
}

/**
 * Which of this computer's MCP servers the bot's chats may use: every one (the default), or only the names listed.
 * The core keeps it (`BotRecord.host_mcp`) and every live chat drops the rest before the change is answered.
 */
function BotHostMcp({ bot, update }: { bot: Bot; update: ReturnType<typeof useUpdate> }) {
	const t = useT();
	const [draft, setDraft] = useState("");
	const allowed = bot.hostMcp ?? null;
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
	const id = useId();
	const update = useUpdate(bot);
	const [name, setName] = useState(bot.name);
	const [appearance, preview] = useOptimistic(bot, (current, patch: Partial<BotAppearance>) => ({
		...current,
		...patch,
	}));
	const [tidyTime, setTidyTime] = useState("03:00");
	const [focus, setFocus] = useState(bot.lookSetting?.focus ?? "");
	useEffect(() => setName(bot.name), [bot.name]);
	useEffect(() => setFocus(bot.lookSetting?.focus ?? ""), [bot.lookSetting?.focus]);
	const look = bot.lookSetting;
	const lookOn = look?.on ?? bot.lookAround !== null;
	const quietToggle = (kind: BotQuietKind, on: boolean) =>
		update({ quiet: on ? bot.quiet.filter(known => known !== kind) : [...bot.quiet, kind] });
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
						{t("bots.settings.thisComputer")}
					</span>
					<span
						className="col-span-full row-start-2 min-w-0 truncate font-mono text-sc-xs text-(--sc-text-muted) select-text @md:col-span-1 @md:col-start-2 @md:row-start-1"
						title={bot.folder}
					>
						{bot.folder}
					</span>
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
			<Group data-bot-look-around gap="gap-2" label={t("bots.settings.schedule")}>
				<SwitchField
					checked={lookOn}
					label={t("bots.settings.lookAround")}
					onCheckedChange={on => update({ lookAround: { on } })}
				/>
				{lookOn && (
					<div className="flex flex-col gap-2 ps-1">
						<Select
							label={t("bots.settings.lookEvery")}
							onChange={event => {
								const every = LOOK_EVERY.find(choice => choice === event.target.value);
								if (every) update({ lookAround: { every } });
							}}
							options={LOOK_EVERY.map(every => ({ value: every, label: t(`bots.settings.lookEvery.${every}`) }))}
							value={look?.every ?? "every-4h"}
						/>
						<SwitchField
							checked={look?.weekdaysOnly ?? true}
							label={t("bots.settings.lookWeekdays")}
							onCheckedChange={weekdaysOnly => update({ lookAround: { weekdaysOnly } })}
						/>
						<div className="flex flex-col gap-1.5">
							<FieldLabel as="label" htmlFor={`${id}-focus`}>
								{t("bots.settings.lookFocus")}
							</FieldLabel>
							<TextArea
								id={`${id}-focus`}
								maxLength={LOOK_FOCUS_MAX}
								onBlur={() => {
									if (focus.trim() !== (look?.focus ?? "")) update({ lookAround: { focus: focus.trim() } });
								}}
								onChange={event => setFocus(event.target.value)}
								rows={2}
								value={focus}
							/>
						</div>
					</div>
				)}
				<div className="grid min-w-0 gap-2 @md:grid-cols-[minmax(0,1fr)_auto] @md:items-center">
					<SwitchField
						checked={bot.tidy !== null}
						className="min-w-0 flex-1"
						disabled={!bot.home}
						label={t("bots.settings.tidy")}
						onCheckedChange={on => update({ tidy: { on, time: tidyTime } })}
					/>
					<Input
						aria-label={t("bots.settings.time", { name: t("bots.settings.tidy") })}
						className="min-w-0 @md:w-36"
						controlSize="sm"
						disabled={!bot.home}
						onBlur={() => {
							if (bot.tidy !== null) update({ tidy: { on: true, time: tidyTime } });
						}}
						onChange={event => setTidyTime(event.target.value)}
						type="time"
						value={tidyTime}
					/>
				</div>
			</Group>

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
				{!bot.device && <TidyUp bot={bot} />}
			</Group>

			<Group label={t("bots.settings.access")}>
				<SettingsRow
					icon={Users}
					meta={
						bot.allPaired
							? t("bots.access.allPaired")
							: bot.reach.length > 0
								? String(bot.reach.length + 1)
								: t("bots.access.onlyYou")
					}
					onClick={bot.device ? undefined : () => onPage("access")}
					page={!bot.device}
					title={t("bots.access.title")}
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
				{!bot.device && (
					<>
						<div className="flex flex-col gap-1" data-bot-skill-projects>
							<FieldLabel>{t("bots.settings.skillProjects")}</FieldLabel>
							{(bot.skillProjects ?? []).map(project => (
								<SettingsRow
									actions={
										<IconButton
											icon={<X />}
											label={t("bots.settings.skillProjectRemove")}
											onClick={() =>
												update({
													skillProjects: (bot.skillProjects ?? []).filter(known => known !== project),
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
								disabled={(bot.skillProjects ?? []).length >= BOT_SKILL_PROJECTS_MAX}
								icon={<Plus />}
								onClick={() =>
									void pickWorkspaceDirectory({ title: t("bots.settings.skillProjectAdd") })
										.then(folder => {
											if (folder && !(bot.skillProjects ?? []).includes(folder))
												update({ skillProjects: [...(bot.skillProjects ?? []), folder] });
										})
										.catch(() => {})
								}
								size="sm"
								variant="ghost"
							>
								{t("bots.settings.skillProjectAdd")}
							</Button>
						</div>
						<SettingsRow
							icon={Plug}
							onClick={() => useUiStore.getState().openSettings("tools:mcp")}
							page
							title={t("bots.settings.mcp")}
						/>
						<BotHostMcp bot={bot} update={update} />
					</>
				)}
			</Group>

			{!bot.device && (
				<Group label={t("bots.settings.package")}>
					<SettingsRow icon={FileDown} onClick={() => void exportBot(bot)} title={t("bots.settings.export")} />
				</Group>
			)}
			{!bot.device && <BotConnectorsSection bot={bot} />}

			<Group gap="gap-2" label={t("bots.settings.notifications")}>
				{BOT_QUIET_KINDS.map(kind => (
					<SwitchField
						checked={!bot.quiet.includes(kind)}
						key={kind}
						label={t(`bots.settings.notify.${kind}`)}
						onCheckedChange={on => quietToggle(kind, on)}
					/>
				))}
			</Group>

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

/** Its SOUL.md or MEMORY.md: read, edit and save; a file changed on disk under an edit is the owner's call. */
function BotFilePage({ bot, file, onBack }: { bot: Bot; file: "SOUL.md" | "MEMORY.md"; onBack: () => void }) {
	const t = useT();
	const [read, setRead] = useState<BotFile | null>(null);
	const [mode, setMode] = useState<"read" | "edit">("read");
	const [draft, setDraft] = useState("");
	const [conflict, setConflict] = useState<BotFile | null>(null);
	const [status, setStatus] = useState<"saved" | "saving" | "unsaved" | null>(null);
	const [topic, setTopic] = useState<{ name: string; content: string } | null>(null);
	useEffect(() => {
		let live = true;
		window.omp.bots
			.file({ id: bot.id, file })
			.then(found => {
				if (!live) return;
				setRead(found);
				setDraft(found.content);
			})
			.catch((error: unknown) => toastError({ title: t("bots.file.readFailed", { file }), error }));
		return () => {
			live = false;
		};
	}, [bot.id, file, t]);
	const save = async (force = false) => {
		if (!read) return;
		setStatus("saving");
		try {
			const saved = await window.omp.bots.file({
				id: bot.id,
				file,
				content: draft,
				expectedMtimeMs: read.mtimeMs,
				force,
			});
			if (saved.changed) {
				setConflict(saved);
				setStatus("unsaved");
				return;
			}
			setRead(saved);
			setStatus("saved");
		} catch (error) {
			setStatus("unsaved");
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
									setRead(conflict);
									setDraft(conflict.content);
									setConflict(null);
									setStatus(null);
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
						setDraft(value);
						setStatus("unsaved");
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
									.file({ id: bot.id, file: `memory/${name}` })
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

/** Who can ask the bot: the owner always, and the devices paired with this computer the owner lets in (`reach`). */
function BotAccessPage({ bot, onBack }: { bot: Bot; onBack: () => void }) {
	const t = useT();
	const update = useUpdate(bot);
	const peers = useRemoteStore(s => s.state?.host.peers ?? []);
	const allowed = bot.allPaired ? peers.map(peer => peer.deviceId) : bot.reach;
	const names = allowed.map(id => peers.find(peer => peer.deviceId === id)?.name ?? id);
	const toggle = (deviceId: string, on: boolean) =>
		update({ reach: on ? [...allowed, deviceId] : allowed.filter(known => known !== deviceId) });
	return (
		<div className="flex flex-col gap-3 p-4" data-bot-access>
			<PageHead onBack={onBack} title={t("bots.access.title")} />
			<Card data-bot-access-summary padding="md">
				<p className="text-sc-sm text-(--sc-text)">
					{bot.allPaired
						? t("bots.access.allPaired")
						: names.length === 0
							? t("bots.access.summaryYou", { bot: bot.name })
							: t("bots.access.summary", { bot: bot.name, devices: names.join(", ") })}
				</p>
				{(bot.allPaired || names.length > 0) && (
					<Button className="mt-2" onClick={() => update({ reach: [] })} size="sm" variant="ghost">
						{t("bots.access.onlyMe")}
					</Button>
				)}
			</Card>
			<SectionLabel>{t("bots.access.devices")}</SectionLabel>
			{peers.length === 0 ? (
				<p className="text-sc-sm text-(--sc-text-muted)">{t("bots.access.noDevices")}</p>
			) : (
				peers.map(peer => (
					<label data-check-label className="flex items-center gap-2 text-sc-sm" key={peer.deviceId}>
						<Checkbox
							checked={allowed.includes(peer.deviceId)}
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
