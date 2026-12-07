/**
 * Agents › GitHub › Projects (Orca `components/github-project/*`, FG29-FG32): projects (v2) table, board and roadmap
 * views, inline cell/card field editing, item side sheet and worktree start (with missing-repo clone flow).
 */
import { ArrowLeft, ExternalLink, FolderKanban, Play } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import type {
	GithubProjectField,
	GithubProjectFieldInput,
	GithubProjectRow,
	GithubProjectSummary,
	GithubProjectTable,
} from "../../../../shared/github";
import { githubLoginLive } from "../../../../shared/github-auth";
import { trackerWorktreeName } from "../../../../shared/trackers";
import { cx, formatTimeAgo } from "../../../lib/format";
import { type GithubLoad, github, useGithubLoad } from "../../../lib/github";
import { useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { startOnItem } from "../../../lib/start-item";
import { useGithubAuthStore } from "../../../stores/github-auth";
import { sameRepo } from "../../../stores/github-nav";
import { focusedTabDevice } from "../../../stores/remote";
import {
	Badge,
	Button,
	Card,
	EmptyState,
	IconButton,
	InlineNotice,
	Input,
	LinkButton,
	ListRow,
	Modal,
	Select,
	Sheet,
} from "../../common";
import { CodeStep, useGithubAuth } from "../../onboarding/GithubSignIn";
import {
	ActionButton,
	ExternalOpenButton,
	fencedItemPrompt,
	LoadSection,
	MarkdownBody,
	MetaGrid,
	RefreshButton,
	SearchSubmit,
	ToolbarInputForm,
} from "../shared";
import { IssueDetail } from "./GithubIssues";
import { CloneDialog } from "./GithubRepos";
import { type GithubSectionProps, GithubToolbar, useGithubMutation } from "./shared";

const LAYOUT_KEYS = ["TABLE_LAYOUT", "BOARD_LAYOUT", "ROADMAP_LAYOUT"] as const;
const LAYOUT_ATTR: Record<string, string> = { TABLE_LAYOUT: "table", BOARD_LAYOUT: "board", ROADMAP_LAYOUT: "roadmap" };
const PROJECT_URL = /^https?:\/\/[^/]+\/(orgs|users)\/([A-Za-z0-9-]+)\/projects\/(\d+)/;
const DAY_MS = 86_400_000;

type Opened = Pick<GithubProjectSummary, "owner" | "ownerType" | "number">;
type SetField = (row: GithubProjectRow, field: GithubProjectField, value: GithubProjectFieldInput | undefined) => void;
interface LayoutProps {
	table: GithubProjectTable;
	busy: string | null;
	onSet: SetField;
	onOpen: (row: GithubProjectRow) => void;
}

const isTitleField = (field: GithubProjectField) => field.kind === "field" && field.dataType === "TITLE";
const editable = (field: GithubProjectField) =>
	field.kind !== "field" || ["TEXT", "NUMBER", "DATE"].includes(field.dataType);

function shown(row: GithubProjectRow, field: GithubProjectField): string {
	if (field.kind === "field") {
		if (field.dataType === "TITLE") return row.title;
		if (field.dataType === "ASSIGNEES") return row.assignees.join(", ");
		if (field.dataType === "LABELS") return row.labels.join(", ");
		if (field.dataType === "REPOSITORY") return row.repository ?? "";
	}
	const v = row.values[field.id];
	if (!v) return "";
	switch (v.kind) {
		case "single-select":
			return v.name;
		case "iteration":
			return v.title;
		case "text":
			return v.text;
		case "number":
			return String(v.number);
		case "date":
			return v.date;
		default:
			return (v.kind === "labels" ? v.labels : v.users).join(", ");
	}
}

/** gh sign-in missing the `project` scope: offer device-code grant in place (local host only). */
function ProjectAccess({ onGranted }: { onGranted: () => void }) {
	const t = useT();
	const { flow } = useGithubAuth();
	const run = useGithubAuthStore(store => store.run);
	const asked = useRef(false);
	useEffect(() => {
		if (!asked.current || flow?.state !== "success") return;
		asked.current = false;
		onGranted();
	}, [flow, onGranted]);
	if (focusedTabDevice() !== undefined) return null;
	return (
		<div className="flex flex-col items-start gap-2 px-6 pt-3 min-[1280px]:px-10" data-project-access>
			{flow?.state === "code" ? (
				<CodeStep flow={flow} />
			) : (
				<ActionButton
					loading={asked.current && githubLoginLive(flow)}
					onClick={() => {
						asked.current = true;
						void run(api => api.startLogin("project"), t("githubAuth.actionFailed"));
					}}
					variant="primary"
				>
					{t("github.projects.grant")}
				</ActionButton>
			)}
			{asked.current && flow?.state === "failed" && (
				<InlineNotice detail={flow.detail} live title={t(`githubAuth.failed.${flow.reason}`)} tone="danger" />
			)}
		</div>
	);
}

function ProjectSection<T>(p: {
	load: GithubLoad<T>;
	empty?: boolean;
	emptyLabel?: string;
	hasData?: boolean;
	children: ReactNode;
}) {
	const t = useT();
	const needsScope = p.load.errorCode === "gh_project_scope";
	return (
		<>
			{needsScope && <ProjectAccess onGranted={p.load.reload} />}
			<LoadSection
				empty={p.empty}
				emptyLabel={p.emptyLabel}
				errorDescription={needsScope ? t("github.projects.scopeMissing") : undefined}
				hasData={p.hasData}
				load={p.load}
			>
				{p.children}
			</LoadSection>
		</>
	);
}

function FieldEditor({
	row,
	field,
	busy,
	onSet,
}: {
	row: GithubProjectRow;
	field: GithubProjectField;
	busy: boolean;
	onSet: SetField;
}) {
	const t = useT();
	const [draft, setDraft] = useState<string | null>(null);
	const value = row.values[field.id];
	if (field.kind === "single-select" || field.kind === "iteration") {
		const isSelect = field.kind === "single-select";
		const current =
			value?.kind === "single-select" ? value.optionId : value?.kind === "iteration" ? value.iterationId : "";
		const choices = isSelect
			? field.options.map(o => ({ value: o.id, label: o.name }))
			: field.iterations.map(i => ({ value: i.id, label: i.title }));
		return (
			<Select
				aria-label={field.name}
				controlSize="sm"
				disabled={busy}
				onChange={e => {
					const next = e.target.value;
					onSet(
						row,
						field,
						!next
							? undefined
							: isSelect
								? { kind: "single-select", optionId: next }
								: { kind: "iteration", iterationId: next },
					);
				}}
				options={[{ value: "", label: t("github.projects.none") }, ...choices]}
				value={current}
			/>
		);
	}
	const text = shown(row, field);
	if (!editable(field)) return <span className="truncate">{text}</span>;
	if (draft === null)
		return (
			<LinkButton className="max-w-full truncate text-left" onClick={() => setDraft(text)} tone="inherit">
				{text || t("github.projects.set")}
			</LinkButton>
		);
	const kind = field.dataType === "NUMBER" ? "number" : field.dataType === "DATE" ? "date" : "text";
	return (
		<form
			onSubmit={e => {
				e.preventDefault();
				const next = draft.trim();
				setDraft(null);
				if (next === text) return;
				if (!next) return onSet(row, field, undefined);
				if (kind === "number") {
					const number = Number(next);
					if (Number.isFinite(number)) onSet(row, field, { kind: "number", number });
				} else onSet(row, field, kind === "date" ? { kind: "date", date: next } : { kind: "text", text: next });
			}}
		>
			<Input
				aria-label={field.name}
				autoFocus
				controlSize="sm"
				onBlur={e => e.currentTarget.form?.requestSubmit()}
				onChange={e => setDraft(e.target.value)}
				onKeyDown={e => e.key === "Escape" && setDraft(null)}
				type={kind}
				value={draft}
			/>
		</form>
	);
}

function ItemTitle({ row, onOpen }: { row: GithubProjectRow; onOpen: (row: GithubProjectRow) => void }) {
	return (
		<LinkButton className="max-w-full truncate text-left" onClick={() => onOpen(row)} tone="inherit">
			{row.title || "—"}
			{row.number !== null && <span className="ml-1 text-(--sc-text-muted)">#{row.number}</span>}
		</LinkButton>
	);
}

function TableView({ table, busy, onSet, onOpen }: LayoutProps) {
	const fields = table.view.fields;
	return (
		<table className="w-full border-collapse text-sc-sm">
			<thead>
				<tr className="border-b border-(--sc-line) text-left text-sc-xs text-(--sc-text-muted)">
					{fields.map(field => (
						<th className="px-2 py-1.5 font-medium whitespace-nowrap" key={field.id} scope="col">
							{field.name}
						</th>
					))}
				</tr>
			</thead>
			<tbody>
				{table.rows.map(row => (
					<tr className="border-b border-(--sc-line) align-middle" data-project-row={row.id} key={row.id}>
						{fields.map(field => (
							<td className="max-w-72 px-2 py-1" key={field.id}>
								{isTitleField(field) ? (
									<ItemTitle onOpen={onOpen} row={row} />
								) : (
									<FieldEditor busy={busy === row.id} field={field} onSet={onSet} row={row} />
								)}
							</td>
						))}
					</tr>
				))}
			</tbody>
		</table>
	);
}

function boardField(table: GithubProjectTable) {
	const single = (fields: GithubProjectField[]) =>
		fields.filter((f): f is Extract<GithubProjectField, { kind: "single-select" }> => f.kind === "single-select");
	return (
		single(table.view.groupBy)[0] ??
		single(table.view.fields).find(f => f.name.toLowerCase() === "status") ??
		single(table.view.fields)[0] ??
		null
	);
}

function BoardView({ table, busy, onSet, onOpen }: LayoutProps) {
	const t = useT();
	const field = boardField(table);
	if (!field) return <EmptyState className="flex-1" size="sm" title={t("github.projects.noBoardField")} />;
	const columns = [
		...field.options.map(o => ({ id: o.id, name: o.name })),
		{ id: "", name: t("github.projects.noValue", { field: field.name }) },
	];
	return (
		<>
			{columns.map(column => {
				const rows = table.rows.filter(row => {
					const v = row.values[field.id];
					return (v?.kind === "single-select" ? v.optionId : "") === column.id;
				});
				return (
					<section aria-label={column.name} className="flex w-64 shrink-0 flex-col gap-2" key={column.id}>
						<h4 className="flex items-center gap-2 text-sc-sm font-semibold text-(--sc-text)">
							{column.name}{" "}
							<Badge size="xs" variant="muted">
								{rows.length}
							</Badge>
						</h4>
						{rows.map(row => (
							<Card className="flex flex-col gap-1.5" key={row.id} padding="sm">
								<ItemTitle onOpen={onOpen} row={row} />
								{row.repository && <span className="text-sc-xs text-(--sc-text-muted)">{row.repository}</span>}
								<FieldEditor busy={busy === row.id} field={field} onSet={onSet} row={row} />
							</Card>
						))}
					</section>
				);
			})}
		</>
	);
}

function span(table: GithubProjectTable, row: GithubProjectRow): [number, number] | null {
	const dates = table.view.fields
		.filter(f => f.kind === "field" && f.dataType === "DATE")
		.map(f => row.values[f.id])
		.flatMap(v => (v?.kind === "date" ? [Date.parse(v.date)] : []))
		.filter(Number.isFinite);
	if (dates.length) return [Math.min(...dates), Math.max(...dates) + DAY_MS];
	for (const f of table.view.fields) {
		const v = row.values[f.id];
		if (v?.kind === "iteration") {
			const start = Date.parse(v.startDate);
			if (Number.isFinite(start)) return [start, start + v.duration * DAY_MS];
		}
	}
	return null;
}

function RoadmapView({ table, onOpen }: Pick<LayoutProps, "table" | "onOpen">) {
	const t = useT();
	const spans = table.rows.map(row => [row, span(table, row)] as const);
	const placed = spans.flatMap(([, r]) => (r ? [r] : []));
	const from = Math.min(...placed.map(r => r[0]));
	const to = Math.max(...placed.map(r => r[1]));
	const width = Math.max(to - from, DAY_MS);
	return (
		<>
			{placed.length > 0 && (
				<div className="mb-2 flex justify-between pl-64 text-sc-xs text-(--sc-text-muted)">
					<span>{new Date(from).toISOString().slice(0, 10)}</span>
					<span>{new Date(to).toISOString().slice(0, 10)}</span>
				</div>
			)}
			<ul className="flex flex-col gap-1">
				{spans.map(([row, range]) => (
					<li className="flex items-center gap-2" key={row.id}>
						<div className="w-62 shrink-0 truncate">
							<ItemTitle onOpen={onOpen} row={row} />
						</div>
						<div className="relative h-5 flex-1 rounded-(--sc-radius-sm) bg-(--sc-surface-elevated)">
							{range ? (
								<div
									className="absolute inset-y-0.5 rounded-(--sc-radius-sm) bg-(--sc-accent)"
									style={{
										left: `${((range[0] - from) / width) * 100}%`,
										width: `${Math.max(((range[1] - range[0]) / width) * 100, 1)}%`,
									}}
								/>
							) : (
								<span className="px-2 text-sc-xs text-(--sc-text-muted)">{t("github.projects.noDates")}</span>
							)}
						</div>
					</li>
				))}
			</ul>
		</>
	);
}

function ItemSheet(p: {
	table: GithubProjectTable;
	row: GithubProjectRow;
	host: string | undefined;
	repoName: string | null;
	busy: boolean;
	onSet: SetField;
	onClose: () => void;
}) {
	const { table, row, host, repoName, busy, onSet, onClose } = p;
	const t = useT();
	const [missing, setMissing] = useState(false);
	const [cloning, setCloning] = useState(false);
	const issue = useGithubLoad(
		row.itemType === "ISSUE" && row.repository && row.number !== null
			? { host, repo: row.repository, op: "issue_get", number: row.number }
			: null,
		`${row.repository}#${row.number}`,
	);
	const start = () => {
		if (!sameRepo(row.repository ?? "", repoName)) return setMissing(true);
		startOnItem({
			name: trackerWorktreeName({ key: String(row.number ?? ""), title: row.title }),
			prompt: fencedItemPrompt(
				t("github.projects.startAsk", { item: `${row.repository}#${row.number}` }),
				"GitHub item",
				"github-item",
				row.title,
				row.url ?? "",
			),
		});
		onClose();
	};
	return (
		<Sheet
			footer={
				<div className="flex flex-wrap gap-2">
					{row.repository && row.number !== null && (
						<ActionButton data-project-start icon={<Play />} onClick={start} variant="primary">
							{t("trackers.start")}
						</ActionButton>
					)}
					{row.url && <ExternalOpenButton url={row.url} />}
				</div>
			}
			onClose={onClose}
			open
			size="lg"
			title={row.title || "—"}
		>
			<div className="flex flex-col gap-4" data-project-item={row.id}>
				<MetaGrid
					className="grid grid-cols-[minmax(8rem,auto)_1fr] items-center gap-x-3 gap-y-1.5 text-sc-sm"
					ddClassName="min-w-0"
					rows={table.view.fields
						.filter(f => !isTitleField(f))
						.map(field => [
							field.name,
							<FieldEditor busy={busy} field={field} key={field.id} onSet={onSet} row={row} />,
						])}
				/>
				{row.itemType === "ISSUE" ? (
					<LoadSection load={issue}>
						{issue.data && row.repository && (
							<IssueDetail issue={issue.data} onChanged={issue.reload} target={{ host, repo: row.repository }} />
						)}
					</LoadSection>
				) : row.itemType === "DRAFT_ISSUE" ? (
					<MarkdownBody content={row.body ?? ""} empty={t("github.projects.draftEmpty")} />
				) : (
					<p className="text-sc-sm text-(--sc-text-muted)">
						{row.repository}#{row.number} · {row.state} · {formatTimeAgo(row.updatedAt)}
					</p>
				)}
			</div>
			<Modal
				footer={
					<>
						<Button onClick={() => setMissing(false)} variant="ghost">
							{t("common.cancel")}
						</Button>
						{row.url && (
							<Button onClick={() => openExternal(row.url ?? "")} variant="secondary">
								{t("github.openOnGithub")}
							</Button>
						)}
						<Button
							onClick={() => {
								setMissing(false);
								setCloning(true);
							}}
							variant="primary"
						>
							{t("github.repos.clone")}
						</Button>
					</>
				}
				onClose={() => setMissing(false)}
				open={missing}
				size="sm"
				title={t("github.projects.missingTitle")}
			>
				<p className="text-sc-md text-(--sc-text-secondary)">
					{t("github.projects.missingBody", { repo: row.repository ?? "" })}
				</p>
			</Modal>
			{cloning && row.repository && (
				<CloneDialog host={host} onClose={() => setCloning(false)} repo={row.repository} />
			)}
		</Sheet>
	);
}

function ProjectView(p: {
	opened: Opened;
	host: string | undefined;
	repoName: string | null;
	targetKey: string;
	onBack: () => void;
}) {
	const { opened, host, repoName, targetKey, onBack } = p;
	const t = useT();
	const [viewId, setViewId] = useState<string | undefined>();
	const [filter, setFilter] = useState<string | null>(null);
	const [query, setQuery] = useState<string | undefined>();
	const [openId, setOpenId] = useState<string | null>(null);
	const { busy, run } = useGithubMutation();
	const table = useGithubLoad(
		{ host, op: "project_view", ...opened, ...(viewId ? { viewId } : {}), ...(query !== undefined ? { query } : {}) },
		`${targetKey}|${opened.owner}/${opened.number}|${viewId ?? ""}|${query ?? "\u0000"}`,
	);
	const data = table.data;
	const setField: SetField = (row, field, value) => {
		if (!data) return;
		void run(
			row.id,
			() =>
				github({
					host,
					op: "project_field",
					projectId: data.project.id,
					itemId: row.id,
					fieldId: field.id,
					...(value ? { value } : {}),
				}),
			{ onSuccess: table.reload },
		);
	};
	const open = data?.rows.find(row => row.id === openId) ?? null;
	const layoutProps = data
		? { busy, onOpen: (r: GithubProjectRow) => setOpenId(r.id), onSet: setField, table: data }
		: null;
	const layout = data?.view.layout;
	return (
		<>
			<GithubToolbar>
				<ActionButton icon={<ArrowLeft />} onClick={onBack} variant="ghost">
					{t("github.projects.all")}
				</ActionButton>
				<span className="min-w-0 truncate text-sc-md font-semibold text-(--sc-text)">
					{data?.project.title ?? `${opened.owner}/${opened.number}`}
				</span>
				{data && data.views.length > 1 && (
					<Select
						aria-label={t("github.projects.view")}
						controlSize="sm"
						onChange={e => {
							setViewId(e.target.value);
							setQuery(undefined);
							setFilter(null);
						}}
						options={data.views.map(view => ({
							value: view.id,
							label: `${view.name} · ${(LAYOUT_KEYS as readonly string[]).includes(view.layout) ? t(`github.projects.layout.${view.layout}`) : view.layout}`,
						}))}
						value={data.view.id}
					/>
				)}
				<SearchSubmit
					label={t("github.projects.filter")}
					onChange={setFilter}
					onSubmit={() => setQuery(filter ?? data?.view.filter ?? "")}
					value={filter ?? query ?? data?.view.filter ?? ""}
				/>
				<RefreshButton loading={table.loading} onClick={table.reload} />
				{data && (
					<IconButton
						icon={<ExternalLink />}
						label={t("github.openOnGithub")}
						onClick={() => openExternal(data.project.url)}
					/>
				)}
			</GithubToolbar>
			<ProjectSection load={table}>
				{data && layoutProps && (
					<div className="flex min-h-0 flex-1 flex-col" data-project-view={data.view.id}>
						{layout && LAYOUT_ATTR[layout] && (
							<div
								className={cx(
									"min-h-0 flex-1 overflow-auto px-6 py-3 min-[1280px]:px-10",
									layout === "BOARD_LAYOUT" && "flex gap-3",
								)}
								data-project-layout={LAYOUT_ATTR[layout]}
							>
								{layout === "TABLE_LAYOUT" && <TableView {...layoutProps} />}
								{layout === "BOARD_LAYOUT" && <BoardView {...layoutProps} />}
								{layout === "ROADMAP_LAYOUT" && <RoadmapView onOpen={layoutProps.onOpen} table={data} />}
							</div>
						)}
					</div>
				)}
			</ProjectSection>
			{open && data && (
				<ItemSheet
					busy={busy === open.id}
					host={host}
					onClose={() => setOpenId(null)}
					onSet={setField}
					repoName={repoName}
					row={open}
					table={data}
				/>
			)}
		</>
	);
}

export function GithubProjects({ target, repoName, targetKey }: GithubSectionProps) {
	const t = useT();
	const host = target.host;
	const [opened, setOpened] = useState<Opened | null>(null);
	const list = useGithubLoad(opened ? null : { host, op: "project_list" }, `${targetKey}|projects`);
	if (opened)
		return (
			<ProjectView
				host={host}
				onBack={() => setOpened(null)}
				opened={opened}
				repoName={repoName}
				targetKey={targetKey}
			/>
		);
	const projects = list.data?.projects ?? [];
	return (
		<>
			<GithubToolbar>
				<ToolbarInputForm
					className="flex min-w-64 flex-1 items-center gap-2"
					invalidMessage={t("github.projects.addressInvalid")}
					label={t("github.projects.address")}
					onSubmit={v => {
						const match = PROJECT_URL.exec(v);
						if (!match) return false;
						setOpened({
							owner: match[2] ?? "",
							ownerType: match[1] === "orgs" ? "organization" : "user",
							number: Number(match[3]),
						});
						return true;
					}}
					placeholder="https://github.com/orgs/owner/projects/1"
					submitLabel={t("github.projects.open")}
				/>
				<RefreshButton loading={list.loading} onClick={list.reload} />
			</GithubToolbar>
			<div className="min-h-0 flex-1 overflow-y-auto px-3 py-2">
				{list.data?.partialFailure && (
					<p className="px-3 pb-2 text-sc-md text-(--sc-text-muted)">
						{t("github.projects.partial", { reason: list.data.partialFailure })}
					</p>
				)}
				<ProjectSection
					empty={projects.length === 0}
					emptyLabel={t("github.projects.empty")}
					hasData={projects.length > 0}
					load={list}
				>
					<ul className="flex flex-col gap-0.5" data-project-list>
						{projects.map(project => (
							<li key={project.id}>
								<ListRow
									leading={<FolderKanban aria-hidden className="size-(--sc-icon-sm) shrink-0" />}
									onClick={() =>
										setOpened({ owner: project.owner, ownerType: project.ownerType, number: project.number })
									}
									secondary={
										<span className="min-w-0 truncate">
											{project.owner} · #{project.number}
										</span>
									}
									size="sm"
									title={project.title}
								/>
							</li>
						))}
					</ul>
				</ProjectSection>
			</div>
		</>
	);
}
