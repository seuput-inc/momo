import { CircleDot, CircleOff, Copy, MessageSquare, Pencil, Play, Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { GithubIssueDetail, GithubIssueState } from "../../../../shared/github";
import { issueTaskPrompt } from "../../../lib/fix-prompts";
import { copyText, formatTimeAgo } from "../../../lib/format";
import { github, useGithubLoad } from "../../../lib/github";
import { uploadGithubImage } from "../../../lib/github-image";
import { useT } from "../../../lib/i18n";
import { sameRepo, useGithubNav } from "../../../stores/github-nav";
import { toast, toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { Badge, Input, MarkdownComposer, MenuButton } from "../../common";
import { PeopleFields, useAssignable } from "../pr/PrPeople";
import {
	ActionButton,
	AsyncMasterDetail,
	CommentsSection,
	DetailArticle,
	ExternalOpenButton,
	FormModal,
	RefreshButton,
	SearchSubmit,
	StateTabs,
	useSearch,
} from "../shared";
import { type GithubSectionProps, GithubToolbar, NeedsRepo, useGithubMutation } from "./shared";

const STATES: GithubIssueState[] = ["open", "closed", "all"];
const drafts = new Map<string, { title: string; body: string }>();

function IssueEditor(p: {
	open: boolean;
	initial: { title: string; body: string };
	heading: string;
	submitLabel: string;
	target: GithubSectionProps["target"];
	draftKey?: string;
	onClose: () => void;
	onSubmit: (value: { title: string; body: string }) => Promise<boolean>;
}) {
	const t = useT();
	const mentions = useAssignable(p.target);
	const form = useRef<HTMLFormElement>(null);
	const kept = p.draftKey ? drafts.get(p.draftKey) : undefined;
	const [draft, setDraft] = useState(kept ?? p.initial);
	const update = (patch: Partial<typeof draft>) => {
		const next = { ...draft, ...patch };
		setDraft(next);
		if (!p.draftKey) return;
		if (next.title || next.body) drafts.set(p.draftKey, next);
		else drafts.delete(p.draftKey);
	};
	return (
		<FormModal
			formId="github-issue-editor"
			formRef={form}
			onClose={p.onClose}
			onSubmit={async () => {
				if (!draft.title.trim() || !(await p.onSubmit({ title: draft.title.trim(), body: draft.body }))) return;
				if (p.draftKey) drafts.delete(p.draftKey);
				p.onClose();
			}}
			open={p.open}
			size="lg"
			submitDisabled={!draft.title.trim()}
			submitLabel={p.submitLabel}
			title={p.heading}
		>
			<Input
				autoFocus
				label={t("github.issues.title")}
				onChange={e => update({ title: e.target.value })}
				value={draft.title}
			/>
			<MarkdownComposer
				label={t("github.issues.body")}
				mentions={mentions}
				onChange={body => update({ body })}
				onImage={file => uploadGithubImage(file, p.target)}
				onSubmit={() => form.current?.requestSubmit()}
				rows={8}
				value={draft.body}
			/>
		</FormModal>
	);
}

function issueBranch(issue: GithubIssueDetail): string {
	const words = issue.title
		.toLowerCase()
		.normalize("NFKD")
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-+|-+$/g, "")
		.slice(0, 48)
		.replace(/-+$/, "");
	return words ? `${issue.number}-${words}` : `issue-${issue.number}`;
}

export function IssueDetail(p: {
	issue: GithubIssueDetail;
	target: GithubSectionProps["target"];
	onChanged: () => void;
}) {
	const { issue, target, onChanged } = p;
	const t = useT();
	const { busy, run } = useGithubMutation();
	const mentions = useAssignable(target);
	const [editing, setEditing] = useState(false);
	const closed = issue.state === "CLOSED";
	const copy = async (what: "url" | "branch" | "prompt") => {
		const text =
			what === "url"
				? issue.url
				: what === "branch"
					? issueBranch(issue)
					: `${t("github.issues.promptLead", { number: issue.number, title: issue.title })}\n${issue.url}\n\n${issue.body}`;
		if (await copyText(text)) toast({ variant: "success", message: t(`github.issues.copied.${what}`) });
		else toastError({ title: t(`github.issues.copyFailed.${what}`), error: "" });
	};
	return (
		<DetailArticle
			actions={
				<>
					<ActionButton
						data-github-issue-start
						icon={<Play />}
						onClick={() =>
							useUiStore
								.getState()
								.openWorktreeDialog({ name: issueBranch(issue), prompt: issueTaskPrompt(issue) })
						}
						variant="primary"
					>
						{t("github.issues.startTask")}
					</ActionButton>
					<ActionButton icon={<Pencil />} onClick={() => setEditing(true)}>
						{t("common.edit")}
					</ActionButton>
					<ActionButton
						icon={closed ? <CircleDot /> : <CircleOff />}
						loading={busy === "state"}
						onClick={() =>
							void run(
								"state",
								() =>
									github({
										...target,
										op: "issue_state",
										number: issue.number,
										state: closed ? "open" : "closed",
									}),
								{ onSuccess: onChanged },
							)
						}
					>
						{t(closed ? "github.issues.reopen" : "github.issues.close")}
					</ActionButton>
					<ExternalOpenButton url={issue.url} />
					<MenuButton
						icon={<Copy />}
						items={(["url", "branch", "prompt"] as const).map(what => ({
							id: what,
							label: t(`github.issues.copy.${what}`),
							onSelect: () => void copy(what),
						}))}
						label={t("github.issues.copy.label")}
						size="sm"
						variant="ghost"
					/>
				</>
			}
			attrs={{ "data-github-issue": issue.number }}
			body={[issue.body, t("github.issues.noBody")]}
			headerExtra={
				<PeopleFields
					assignees={issue.assignees}
					editable
					kind="issue"
					labels={issue.labels}
					number={issue.number}
					onChanged={onChanged}
					target={target}
				/>
			}
			meta={
				<>
					<Badge variant={closed ? "muted" : "success"}>
						{t(closed ? "github.issues.closed" : "github.issues.open")}
					</Badge>
					<span>{issue.author}</span>
					<span>{formatTimeAgo(issue.updatedAt)}</span>
				</>
			}
			title={issue.title}
			titleSuffix={`#${issue.number}`}
		>
			<CommentsSection
				ariaLabel={t("github.issues.comments")}
				busy={busy === "comment"}
				comments={issue.comments.map((entry, index) => ({ ...entry, key: `${index}:${entry.createdAt}` }))}
				composer={(value, onChange) => (
					<MarkdownComposer
						label={t("github.issues.addComment")}
						mentions={mentions}
						onChange={onChange}
						onImage={file => uploadGithubImage(file, target)}
						rows={3}
						value={value}
					/>
				)}
				onSubmit={body =>
					run("comment", () => github({ ...target, op: "issue_comment", number: issue.number, body }), {
						onSuccess: onChanged,
					})
				}
				submitLabel={t("github.issues.comment")}
			/>
			{editing && (
				<IssueEditor
					heading={t("github.issues.editTitle", { number: issue.number })}
					initial={{ title: issue.title, body: issue.body }}
					onClose={() => setEditing(false)}
					onSubmit={value =>
						run("edit", () => github({ ...target, op: "issue_edit", number: issue.number, ...value }), {
							onSuccess: onChanged,
						})
					}
					open
					submitLabel={t("common.save")}
					target={target}
				/>
			)}
		</DetailArticle>
	);
}

export function GithubIssues({ target, repoName, targetKey }: GithubSectionProps) {
	const t = useT();
	const [state, setState] = useState<GithubIssueState>("open");
	const q = useSearch();
	const [selected, setSelected] = useState<number | null>(null);
	const [creating, setCreating] = useState(false);
	const { run } = useGithubMutation();
	const asked = useGithubNav(nav => nav.issue);
	useEffect(() => {
		if (!asked || !sameRepo(asked.repo, repoName)) return;
		setState("all");
		setSelected(asked.number);
		useGithubNav.setState({ issue: null });
	}, [asked, repoName]);
	const list = useGithubLoad(
		repoName ? { ...target, op: "issue_list", state, search: q.search || undefined } : null,
		`${targetKey}|${state}|${q.search}`,
	);
	const detail = useGithubLoad(
		repoName && selected !== null ? { ...target, op: "issue_get", number: selected } : null,
		`${targetKey}|${selected}`,
	);
	if (!repoName) return <NeedsRepo />;
	return (
		<>
			<GithubToolbar>
				<StateTabs
					active={state}
					ariaLabel={t("github.issues.stateFilter")}
					labelFor={id => t(`github.issues.state.${id}`)}
					onChange={setState}
					values={STATES}
				/>
				<SearchSubmit label={t("github.issues.search")} {...q.props} />
				<RefreshButton loading={list.loading} onClick={list.reload} />
				<ActionButton icon={<Plus />} onClick={() => setCreating(true)}>
					{t("github.issues.new")}
				</ActionButton>
			</GithubToolbar>
			<AsyncMasterDetail
				detail={detail}
				emptyLabel={t("github.issues.empty")}
				keyOf={item => item.number}
				label={t("github.issues.list")}
				list={list}
				onSelect={setSelected}
				renderDetail={(data, reloadBoth) => <IssueDetail issue={data} onChanged={reloadBoth} target={target} />}
				rowOf={item => ({
					leading: (
						<CircleDot
							aria-hidden
							className={`size-(--sc-icon-sm) shrink-0 ${item.state === "OPEN" ? "text-(--sc-success)" : "text-(--sc-text-subtle)"}`}
						/>
					),
					title: item.title,
					secondary: (
						<>
							<span className="shrink-0 tabular-nums">#{item.number}</span>
							<span className="min-w-0 flex-1 truncate">{item.author}</span>
							{item.commentCount > 0 && (
								<span className="flex shrink-0 items-center gap-0.5 tabular-nums">
									<MessageSquare aria-hidden className="size-3" />
									<span aria-hidden>{item.commentCount}</span>
									<span className="sr-only">
										{t("github.issues.commentCount", { count: item.commentCount })}
									</span>
								</span>
							)}
							<span className="shrink-0">{formatTimeAgo(item.updatedAt)}</span>
						</>
					),
				})}
				rows={list.data ?? []}
				selected={selected}
			/>
			{creating && (
				<IssueEditor
					draftKey={`${target.host ?? ""}|${repoName}`}
					heading={t("github.issues.newTitle", { repo: repoName })}
					initial={{ title: "", body: "" }}
					onClose={() => setCreating(false)}
					onSubmit={value =>
						run(
							"create",
							async () => {
								const created = await github({ ...target, op: "issue_create", ...value });
								if (created.number) setSelected(created.number);
							},
							{ success: t("github.issues.created"), onSuccess: list.reload },
						)
					}
					open
					submitLabel={t("github.issues.create")}
					target={target}
				/>
			)}
		</>
	);
}
