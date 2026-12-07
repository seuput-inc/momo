/**
 * Agents › GitHub (C94–C99): issues, projects, Actions, releases, notifications and
 * repositories of the focused tab's machine's `gh`, plus the host's API quota popover.
 */
import { CircleDot, Gauge, GitFork, Pencil, Plus, Rocket, Tag } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import {
	GITHUB_REPO_PATTERN,
	type GithubRateResource,
	type GithubReleaseDetail,
	type GithubTarget,
} from "../../../../shared/github";
import { formatBytes, formatClock, formatTimeAgo, uiLocale } from "../../../lib/format";
import { github, useGithubLoad } from "../../../lib/github";
import { useT } from "../../../lib/i18n";
import { sameRepo, useGithubNav } from "../../../stores/github-nav";
import {
	Badge,
	ConfirmDialog,
	ErrorDetail,
	Input,
	Popover,
	ProgressBar,
	SegmentedChoice,
	Select,
	SkeletonRows,
	Switch,
	TextArea,
} from "../../common";
import {
	ActionButton,
	AsyncMasterDetail,
	DetailArticle,
	ErrorEmpty,
	FormModal,
	GithubAuthGate,
	ProbeSkeleton,
	RefreshButton,
	StateTabs,
	ToolbarInputForm,
	tOptions,
} from "../shared";
import { GithubActions } from "./GithubActions";
import { GithubIssues } from "./GithubIssues";
import { GithubNotifications } from "./GithubNotifications";
import { GithubProjects } from "./GithubProjects";
import { GithubRepos } from "./GithubRepos";
import { type GithubSectionProps, GithubToolbar, NeedsRepo, useGithubMutation } from "./shared";

const SECTIONS = ["issues", "projects", "actions", "releases", "notifications", "repos"] as const;
type Section = (typeof SECTIONS)[number];

interface ReleaseDraft {
	tag: string;
	title: string;
	notes: string;
	target: string;
	draft: boolean;
	prerelease: boolean;
}

function ReleaseEditor(p: {
	initial: ReleaseDraft;
	editing: boolean;
	onClose: () => void;
	onSubmit: (value: ReleaseDraft) => Promise<boolean>;
}) {
	const t = useT();
	const [value, setValue] = useState(p.initial);
	const valid = Boolean(value.tag.trim() && value.title.trim()) && !/^-|\s/.test(value.tag.trim());
	return (
		<FormModal
			formId="github-release-editor"
			onClose={p.onClose}
			onSubmit={async () => {
				if (
					valid &&
					(await p.onSubmit({
						...value,
						tag: value.tag.trim(),
						title: value.title.trim(),
						target: value.target.trim(),
					}))
				)
					p.onClose();
			}}
			open
			size="lg"
			submitDisabled={!valid}
			submitLabel={t(p.editing ? "common.save" : "github.releases.create")}
			title={t(p.editing ? "github.releases.editTitle" : "github.releases.newTitle", { tag: p.initial.tag })}
		>
			<div className="grid grid-cols-2 gap-3">
				<Input
					autoFocus={!p.editing}
					disabled={p.editing}
					label={t("github.releases.tag")}
					mono
					onChange={e => setValue({ ...value, tag: e.target.value })}
					placeholder="v1.0.0"
					value={value.tag}
				/>
				{!p.editing && (
					<Input
						hint={t("github.releases.targetHint")}
						label={t("github.releases.target")}
						mono
						onChange={e => setValue({ ...value, target: e.target.value })}
						value={value.target}
					/>
				)}
			</div>
			<Input
				autoFocus={p.editing}
				label={t("github.releases.title")}
				onChange={e => setValue({ ...value, title: e.target.value })}
				value={value.title}
			/>
			<TextArea
				autoGrow
				label={t("github.releases.notes")}
				onChange={e => setValue({ ...value, notes: e.target.value })}
				rows={8}
				value={value.notes}
			/>
			<div className="flex flex-wrap gap-6">
				{(["draft", "prerelease"] as const).map(key => (
					<Switch
						checked={value[key]}
						key={key}
						label={t(`github.releases.${key}`)}
						onCheckedChange={checked => setValue({ ...value, [key]: checked })}
					/>
				))}
			</div>
		</FormModal>
	);
}

function ReleaseBadges({ release }: { release: { isDraft: boolean; isPrerelease: boolean; isLatest: boolean } }) {
	const t = useT();
	return (
		<>
			{release.isDraft && <Badge variant="warning">{t("github.releases.draft")}</Badge>}
			{release.isPrerelease && <Badge variant="info">{t("github.releases.prerelease")}</Badge>}
			{release.isLatest && <Badge variant="success">{t("github.releases.latest")}</Badge>}
		</>
	);
}

function ReleaseDetail({
	release,
	target,
	onChanged,
}: {
	release: GithubReleaseDetail;
	target: GithubTarget;
	onChanged: () => void;
}) {
	const t = useT();
	const { busy, run } = useGithubMutation();
	const [editing, setEditing] = useState(false);
	const [publishing, setPublishing] = useState(false);
	const baseDraft: ReleaseDraft = {
		tag: release.tag,
		title: release.name || release.tag,
		notes: release.body,
		target: release.target,
		draft: release.isDraft,
		prerelease: release.isPrerelease,
	};
	const save = (value: ReleaseDraft, success?: string) =>
		run(
			"edit",
			() =>
				github({
					...target,
					op: "release_edit",
					tag: release.tag,
					title: value.title,
					notes: value.notes,
					draft: value.draft,
					prerelease: value.prerelease,
				}),
			{ success, onSuccess: onChanged },
		);
	return (
		<DetailArticle
			actions={
				<>
					<ActionButton icon={<Pencil />} onClick={() => setEditing(true)}>
						{t("common.edit")}
					</ActionButton>
					{release.isDraft && (
						<ActionButton
							icon={<Rocket />}
							loading={busy === "edit" && publishing}
							onClick={() => setPublishing(true)}
							variant="primary"
						>
							{t("github.releases.publish")}
						</ActionButton>
					)}
				</>
			}
			attrs={{ "data-github-release": release.tag }}
			body={[release.body, t("github.releases.noNotes")]}
			externalUrl={release.url || undefined}
			meta={
				<>
					<span className="font-mono">{release.tag}</span>
					{release.target && <span className="font-mono">{release.target}</span>}
					<span>{formatTimeAgo(release.publishedAt || release.createdAt)}</span>
					<ReleaseBadges release={release} />
				</>
			}
			title={release.name || release.tag}
		>
			{release.assets.length > 0 && (
				<section aria-label={t("github.releases.assets")} className="border-t border-(--sc-line) pt-4">
					<h4 className="mb-2 text-sc-sm font-semibold text-(--sc-text)">{t("github.releases.assets")}</h4>
					<ul className="flex flex-col gap-1 text-sc-sm">
						{release.assets.map(asset => (
							<li className="flex items-center gap-3" key={asset.name}>
								<span className="min-w-0 flex-1 truncate font-mono text-(--sc-text)">{asset.name}</span>
								<span className="shrink-0 tabular-nums text-(--sc-text-muted)">{formatBytes(asset.size)}</span>
								<span className="shrink-0 tabular-nums text-(--sc-text-muted)">
									{t("github.releases.downloads", { count: asset.downloads })}
								</span>
							</li>
						))}
					</ul>
				</section>
			)}
			{editing && <ReleaseEditor editing initial={baseDraft} onClose={() => setEditing(false)} onSubmit={save} />}
			<ConfirmDialog
				busy={busy !== null}
				confirmLabel={t("github.releases.publish")}
				consequence={t("github.releases.publishConfirm", { tag: release.tag })}
				onCancel={() => setPublishing(false)}
				onConfirm={() =>
					void save({ ...baseDraft, draft: false }, t("github.releases.published")).then(() =>
						setPublishing(false),
					)
				}
				open={publishing}
				title={t("github.releases.publishTitle")}
			/>
		</DetailArticle>
	);
}

function GithubReleases({ target, repoName, targetKey }: GithubSectionProps) {
	const t = useT();
	const [selected, setSelected] = useState<string | null>(null);
	const [creating, setCreating] = useState(false);
	const { run } = useGithubMutation();
	const list = useGithubLoad(repoName ? { ...target, op: "release_list" } : null, targetKey);
	const detail = useGithubLoad(
		repoName && selected !== null ? { ...target, op: "release_get", tag: selected } : null,
		`${targetKey}|${selected}`,
	);
	if (!repoName) return <NeedsRepo />;
	return (
		<>
			<GithubToolbar>
				<ActionButton icon={<Plus />} onClick={() => setCreating(true)}>
					{t("github.releases.new")}
				</ActionButton>
				<RefreshButton className="ml-auto" loading={list.loading} onClick={list.reload} />
			</GithubToolbar>
			<AsyncMasterDetail
				detail={detail}
				emptyLabel={t("github.releases.empty")}
				keyOf={item => item.tag}
				label={t("github.releases.list")}
				list={list}
				onSelect={setSelected}
				renderDetail={(data, reloadBoth) => (
					<ReleaseDetail key={data.tag} onChanged={reloadBoth} release={data} target={target} />
				)}
				rowOf={item => ({
					leading: <Tag aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />,
					title: item.name || item.tag,
					secondary: (
						<>
							<span className="min-w-0 truncate font-mono">{item.tag}</span>
							<ReleaseBadges release={item} />
							<span className="ml-auto shrink-0">{formatTimeAgo(item.publishedAt || item.createdAt)}</span>
						</>
					),
				})}
				rows={list.data ?? []}
				selected={selected}
			/>
			{creating && (
				<ReleaseEditor
					editing={false}
					initial={{ tag: "", title: "", notes: "", target: "", draft: true, prerelease: false }}
					onClose={() => setCreating(false)}
					onSubmit={value =>
						run(
							"create",
							() => github({ ...target, op: "release_create", ...value, target: value.target || undefined }),
							{
								success: t(value.draft ? "github.releases.createdDraft" : "github.releases.created"),
								onSuccess: () => {
									list.reload();
									setSelected(value.tag);
								},
							},
						)
					}
				/>
			)}
		</>
	);
}

/** GitHub API quota of the chosen host: REST, GraphQL and search, read on demand when the popover opens. */
function GithubQuota({ target }: { target: GithubTarget }) {
	const t = useT();
	const anchor = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState(false);
	const [rows, setRows] = useState<GithubRateResource[] | null>(null);
	const [error, setError] = useState<unknown>(null);
	const num = (v: number) => v.toLocaleString(uiLocale());
	return (
		<>
			<ActionButton
				icon={<Gauge />}
				onClick={() => {
					setOpen(true);
					setError(null);
					github({ op: "rate_limit", ...(target.host ? { host: target.host } : {}) }).then(setRows, setError);
				}}
				ref={anchor}
				variant="ghost"
			>
				{t("github.quota.open")}
			</ActionButton>
			<Popover anchorRef={anchor} ariaLabel={t("github.quota.title")} onClose={() => setOpen(false)} open={open}>
				<div className="flex w-72 flex-col gap-3" data-github-quota>
					<p className="text-sc-sm font-semibold text-(--sc-text)">{t("github.quota.title")}</p>
					{error ? (
						<ErrorDetail error={error} />
					) : !rows ? (
						<SkeletonRows label={t("github.quota.reading")} widths={[90, 90, 90]} />
					) : (
						rows.map(row => (
							<div className="flex flex-col gap-1" key={row.name}>
								<ProgressBar
									label={t(`github.quota.${row.name}`)}
									labelCase="keep"
									value={row.limit > 0 ? row.remaining / row.limit : 0}
									valueText={t("github.quota.left", { left: num(row.remaining), limit: num(row.limit) })}
								/>
								<span className="text-sc-xs text-(--sc-text-muted)">
									{t("github.quota.resets", { time: formatClock(row.reset * 1000) })}
								</span>
							</div>
						))
					)}
				</div>
			</Popover>
		</>
	);
}

export function GithubCenter() {
	const t = useT();
	const [section, setSection] = useState<Section>("issues");
	const [host, setHost] = useState("");
	const [repoInput, setRepoInput] = useState("");
	const [repoOverride, setRepoOverride] = useState<string | null>(null);
	const probe = useGithubLoad({ op: "hosts" }, "hosts");
	const origin = useGithubLoad(
		probe.data?.repo && !host ? { op: "repo_get" } : null,
		`origin|${probe.data?.repo ?? ""}`,
	);
	const asked = useGithubNav(state => state.issue);
	const checkout = probe.data?.repo;
	useEffect(() => {
		if (!asked || checkout === undefined) return;
		setSection("issues");
		setHost("");
		setRepoOverride(sameRepo(asked.repo, checkout) ? null : asked.repo);
	}, [asked, checkout]);

	const recheck = <ActionButton onClick={probe.reload}>{t("prCenter.recheck")}</ActionButton>;
	if (!probe.data) {
		if (!probe.error) return <ProbeSkeleton label={t("github.probing")} widths={[58, 44, 66, 40, 52]} />;
		if (probe.errorCode === "gh_missing")
			return (
				<GithubAuthGate icon={<GitFork />} onSignedIn={probe.reload} reason="gh_missing" recheckAction={recheck} />
			);
		return <ErrorEmpty actions={recheck} error={probe.error} icon={<GitFork />} title={t("github.probeFailed")} />;
	}

	const { hosts, repo: checkoutRepo } = probe.data;
	if (hosts.length === 0)
		return (
			<GithubAuthGate
				icon={<GitFork />}
				onSignedIn={probe.reload}
				reason="gh_unauthenticated"
				recheckAction={recheck}
			/>
		);

	const target: GithubTarget = { host: host || undefined, repo: repoOverride ?? undefined };
	const parent = !host && (repoOverride === null || repoOverride === origin.data?.parent) ? origin.data?.parent : null;
	const repoName = repoOverride ?? (host ? null : checkoutRepo);
	const targetKey = `${host}|${repoOverride ?? ""}`;
	const sectionProps = { target, repoName, targetKey };
	const placeholder = checkoutRepo && !host ? checkoutRepo : "owner/name";
	const repoInField = repoName !== null && repoName === (repoInput.trim() || placeholder);
	const resetRepo = () => {
		setRepoOverride(null);
		setRepoInput("");
	};
	return (
		<div className="flex min-h-0 flex-1 flex-col" data-github-center>
			<div className="flex shrink-0 flex-wrap items-center gap-3 border-b border-(--sc-line) px-6 py-3 min-[1280px]:px-10">
				{hosts.length > 1 && (
					<Select
						aria-label={t("github.host")}
						controlSize="sm"
						onChange={e => {
							setHost(e.target.value === hosts[0] ? "" : e.target.value);
							resetRepo();
						}}
						options={hosts.map(value => ({ value, label: value }))}
						value={host || hosts[0]}
					/>
				)}
				<ToolbarInputForm
					extra={
						repoOverride && (
							<ActionButton onClick={resetRepo} variant="ghost">
								{t(checkoutRepo && !host ? "github.useProjectRepository" : "common.clear")}
							</ActionButton>
						)
					}
					invalidMessage={t("github.repositoryInvalid")}
					label={t("github.repository")}
					leadingIcon={<CircleDot />}
					onChange={setRepoInput}
					onSubmit={value => {
						if (!value) {
							setRepoOverride(null);
							return true;
						}
						if (!GITHUB_REPO_PATTERN.test(value)) return false;
						setRepoOverride(value);
						return true;
					}}
					placeholder={placeholder}
					submitLabel={t("github.useRepository")}
					value={repoInput}
				/>
				{!repoInField && (
					<span className="min-w-0 truncate font-mono text-sc-sm text-(--sc-text-muted)" data-github-repo-shown>
						{repoName ?? t("github.noRepository")}
					</span>
				)}
				{parent && (
					<SegmentedChoice
						aria-label={t("github.source.label")}
						fit="content"
						onChange={value => {
							const upstream = value === "upstream";
							setRepoOverride(upstream ? parent : null);
							setRepoInput(upstream ? parent : "");
						}}
						optionAttr="data-github-source"
						options={tOptions(t, "github.source", ["origin", "upstream"] as const)}
						value={repoOverride === parent ? "upstream" : "origin"}
					/>
				)}
				<GithubQuota target={target} />
				<StateTabs
					active={section}
					ariaLabel={t("github.sections")}
					className="ml-auto"
					labelFor={id => t(`github.section.${id}`)}
					onChange={setSection}
					values={SECTIONS}
				/>
			</div>
			{section === "issues" && <GithubIssues {...sectionProps} />}
			{section === "projects" && <GithubProjects {...sectionProps} />}
			{section === "actions" && <GithubActions {...sectionProps} />}
			{section === "releases" && <GithubReleases {...sectionProps} />}
			{section === "notifications" && <GithubNotifications target={target} targetKey={targetKey} />}
			{section === "repos" && (
				<GithubRepos
					onUse={repo => {
						setRepoOverride(repo);
						setRepoInput(repo);
						setSection("issues");
					}}
					target={target}
					targetKey={targetKey}
				/>
			)}
		</div>
	);
}
