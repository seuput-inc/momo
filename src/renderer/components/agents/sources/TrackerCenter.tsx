/**
 * Agents › GitHub's non-GitHub work sources: Linear and Jira trackers (over their APIs) and GitLab merge requests
 * (over the focused tab's machine's `glab`).
 */
import { Circle, CircleCheck, CircleDashed, CircleDot, CircleX, GitMerge, Play, Trash2 } from "lucide-react";
import { type ReactNode, useEffect, useId, useState } from "react";
import { GITLAB_PROJECT_PATTERN, type GitlabMrDetail, type GitlabMrState } from "../../../../shared/gitlab";
import {
	type TrackerDetail as Detail,
	type JiraAuthType,
	TRACKER_PROVIDER_PRESETS,
	type TrackerPreset,
	type TrackerProvider,
	type TrackerStateCategory,
	type TrackersState,
	trackerStartPrompt,
	trackerWorktreeName,
} from "../../../../shared/trackers";
import { type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { cx, formatClock, formatTimeAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { startOnItem } from "../../../lib/start-item";
import { gitlab, trackerErrorText, useGitlabLoad, useTrackerLoad } from "../../../lib/trackers";
import { focusedTabDevice } from "../../../stores/remote";
import { toastError } from "../../../stores/toast";
import {
	Badge,
	Banner,
	Button,
	ConfirmDialog,
	EmptyState,
	ErrorDetail,
	FieldLabel,
	IconButton,
	InlineNotice,
	Input,
	LinkButton,
	ListRow,
	SegmentedChoice,
	Select,
} from "../../common";
import { GithubToolbar } from "../github/shared";
import {
	ActionButton,
	AsyncMasterDetail,
	CommentsSection,
	DetailArticle,
	FormModal,
	fencedItemPrompt,
	ProbeSkeleton,
	RefreshButton,
	SearchSubmit,
	StateTabs,
	ToolbarInputForm,
	tOptions,
	useAction,
	useSearch,
} from "../shared";

const LINEAR_KEYS_URL = "https://linear.app/settings/account/security";
const ATLASSIAN_TOKENS_URL = "https://id.atlassian.com/manage-profile/security/api-tokens";
const GLAB_INSTALL_URL = "https://gitlab.com/gitlab-org/cli#installation";
const GITLAB_STATES: GitlabMrState[] = ["opened", "merged", "closed", "all"];

const CATEGORY_ICON: Record<TrackerStateCategory, [typeof Circle, string]> = {
	backlog: [CircleDashed, "text-(--sc-text-subtle)"],
	unstarted: [Circle, "text-(--sc-text-muted)"],
	started: [CircleDot, "text-(--sc-warning)"],
	completed: [CircleCheck, "text-(--sc-success)"],
	canceled: [CircleX, "text-(--sc-text-subtle)"],
};

function CenteredScroll({ children }: { children: ReactNode }) {
	return <div className="flex min-h-0 flex-1 flex-col overflow-y-auto">{children}</div>;
}

function TrackerConnectForm(p: {
	provider: TrackerProvider;
	formId: string;
	onConnected: (state: TrackersState) => void;
	onBusy?: (busy: boolean) => void;
}) {
	const t = useT();
	const authId = useId();
	const [form, setForm] = useState({
		apiKey: "",
		siteUrl: "",
		email: "",
		token: "",
		authType: "cloud" as JiraAuthType,
	});
	const [error, setError] = useState<InlineFailure | null>(null);
	const set = <K extends keyof typeof form>(key: K, value: (typeof form)[K]) =>
		setForm(cur => ({ ...cur, [key]: value }));
	const cloud = form.authType === "cloud";
	const ready =
		p.provider === "linear" ? form.apiKey.trim() !== "" : form.siteUrl.trim() !== "" && form.token.trim() !== "";
	return (
		<form
			className="flex flex-col gap-3"
			data-tracker-connect={p.provider}
			id={p.formId}
			onSubmit={async e => {
				e.preventDefault();
				if (!ready) return;
				setError(null);
				p.onBusy?.(true);
				try {
					const state = await window.omp.trackers.accounts({
						action: "connect",
						draft:
							p.provider === "linear"
								? { provider: p.provider, apiKey: form.apiKey }
								: {
										provider: p.provider,
										siteUrl: form.siteUrl,
										email: form.email,
										token: form.token,
										authType: form.authType,
									},
					});
					setForm(cur => ({ ...cur, apiKey: "", token: "" }));
					p.onConnected(state);
				} catch (cause) {
					setError({
						message: inlineFailure(cause, t("trackers.connectFailed")).message,
						cause: trackerErrorText(cause),
					});
				} finally {
					p.onBusy?.(false);
				}
			}}
		>
			{p.provider === "linear" ? (
				<>
					<Input
						autoComplete="off"
						hint={t("trackers.linear.keyHint")}
						label={t("trackers.linear.key")}
						onChange={e => set("apiKey", e.target.value)}
						type="password"
						value={form.apiKey}
					/>
					<LinkButton
						className="self-start text-sc-sm"
						onClick={() => openExternal(LINEAR_KEYS_URL)}
						tone="accent"
					>
						{t("trackers.linear.keyLink")}
					</LinkButton>
				</>
			) : (
				<>
					<div className="flex flex-col gap-1.5">
						<FieldLabel as="span" id={authId}>
							{t("trackers.jira.kind")}
						</FieldLabel>
						<SegmentedChoice
							aria-labelledby={authId}
							fit="content"
							onChange={v => set("authType", v)}
							optionAttr="data-jira-auth"
							options={tOptions(t, "trackers.jira", ["cloud", "server"] as const)}
							value={form.authType}
						/>
					</div>
					<Input
						autoComplete="url"
						label={t("trackers.jira.site")}
						onChange={e => set("siteUrl", e.target.value)}
						placeholder={cloud ? "your-team.atlassian.net" : "jira.example.com"}
						value={form.siteUrl}
					/>
					<Input
						autoComplete="email"
						hint={t(cloud ? "trackers.jira.emailHintCloud" : "trackers.jira.emailHintServer")}
						label={t(cloud ? "trackers.jira.email" : "trackers.jira.user")}
						onChange={e => set("email", e.target.value)}
						value={form.email}
					/>
					<Input
						autoComplete="off"
						label={t(
							cloud ? "trackers.jira.token" : form.email.trim() ? "trackers.jira.password" : "trackers.jira.pat",
						)}
						onChange={e => set("token", e.target.value)}
						type="password"
						value={form.token}
					/>
					{cloud && (
						<LinkButton
							className="self-start text-sc-sm"
							onClick={() => openExternal(ATLASSIAN_TOKENS_URL)}
							tone="accent"
						>
							{t("trackers.jira.tokenLink")}
						</LinkButton>
					)}
				</>
			)}
			{error && <InlineNotice detail={error.cause} live title={error.message} tone="danger" />}
		</form>
	);
}

function TrackerConnectCard(p: { provider: TrackerProvider; onConnected: (s: TrackersState) => void }) {
	const t = useT();
	const formId = useId();
	const [busy, setBusy] = useState(false);
	return (
		<div className="mx-auto flex w-full max-w-lg flex-col gap-4 px-6 py-8" data-tracker-connect-card={p.provider}>
			<div className="flex flex-col gap-1">
				<h2 className="text-sc-lg font-semibold text-(--sc-text)">{t(`trackers.${p.provider}.connectTitle`)}</h2>
				<p className="text-sc-sm text-(--sc-text-secondary)">{t(`trackers.${p.provider}.connectHint`)}</p>
			</div>
			<TrackerConnectForm formId={formId} onBusy={setBusy} onConnected={p.onConnected} provider={p.provider} />
			<div>
				<Button form={formId} loading={busy} type="submit" variant="primary">
					{t("trackers.connect")}
				</Button>
			</div>
		</div>
	);
}

function StateIcon({ category }: { category: TrackerStateCategory }) {
	const [Icon, tone] = CATEGORY_ICON[category];
	return <Icon aria-hidden className={cx("size-(--sc-icon-sm) shrink-0", tone)} />;
}

function ItemDetail({ item, onChanged }: { item: Detail; onChanged: () => void }) {
	const t = useT();
	const [wantStates, setWantStates] = useState(false);
	const { busy, run } = useAction<"comment" | "state">();
	const states = useTrackerLoad(
		wantStates ? { action: "states", accountId: item.accountId, id: item.id } : null,
		`${item.accountId}|${item.id}`,
	);
	const write = (what: "comment" | "state", action: () => Promise<unknown>) =>
		run(what, action, { errorTitle: t("trackers.writeFailed"), formatError: trackerErrorText, onSuccess: onChanged });
	const priority =
		item.priority?.name ?? (item.priority?.value ? t(`trackers.linear.priority.${item.priority.value}`) : null);
	return (
		<DetailArticle
			actions={
				<>
					<ActionButton
						data-tracker-start
						icon={<Play />}
						onClick={() =>
							startOnItem({
								name: trackerWorktreeName(item),
								prompt: trackerStartPrompt(item, t("trackers.startAsk", { key: item.key })),
								...(item.branchName ? { branch: item.branchName } : {}),
							})
						}
						variant="primary"
					>
						{t("trackers.start")}
					</ActionButton>
					<Select
						aria-label={t("trackers.moveTo")}
						controlSize="sm"
						disabled={busy === "state"}
						onChange={e => {
							const stateId = e.target.value;
							if (stateId)
								void write("state", () =>
									window.omp.trackers.command({
										action: "setState",
										accountId: item.accountId,
										id: item.id,
										stateId,
									}),
								);
						}}
						onFocus={() => setWantStates(true)}
						onPointerDown={() => setWantStates(true)}
						options={[
							{ value: "", label: states.loading ? t("common.loading") : t("trackers.moveTo") },
							...(states.data ?? []).map(o => ({ value: o.id, label: o.name })),
						]}
						value=""
					/>
				</>
			}
			attrs={{ "data-tracker-item": item.key }}
			beforeActions={
				item.labels.length > 0 && (
					<div className="flex flex-wrap gap-1">
						{item.labels.map(label => (
							<Badge key={label} size="xs" variant="muted">
								{label}
							</Badge>
						))}
					</div>
				)
			}
			body={[item.description, t("trackers.noDescription")]}
			externalLabel={t(`trackers.${item.provider}.open`)}
			externalUrl={item.url}
			headerExtra={states.error && <p className="text-sc-sm text-(--sc-danger)">{states.error}</p>}
			meta={
				<>
					<Badge variant={item.state.category === "completed" ? "success" : "muted"}>{item.state.name}</Badge>
					{priority && <span>{priority}</span>}
					{item.assignee && <span>{item.assignee.name}</span>}
					{item.container && <span>{item.container.name}</span>}
					<span>{item.accountLabel}</span>
					<span>{formatTimeAgo(item.updatedAt)}</span>
				</>
			}
			title={item.title}
			titleSuffix={item.key}
		>
			{item.children.length > 0 && (
				<section aria-label={t("trackers.children")} className="flex flex-col gap-1">
					<h4 className="text-sc-sm font-semibold text-(--sc-text)">{t("trackers.children")}</h4>
					{item.children.map(child => (
						<ListRow
							key={child.key}
							onClick={() => openExternal(child.url)}
							secondary={<span className="shrink-0">{child.key}</span>}
							size="sm"
							title={child.title}
						/>
					))}
				</section>
			)}
			<CommentsSection
				ariaLabel={t("trackers.comments")}
				busy={busy === "comment"}
				comments={item.comments.map(entry => ({ ...entry, key: entry.id }))}
				inputLabel={t("trackers.addComment")}
				onSubmit={body =>
					write("comment", () =>
						window.omp.trackers.command({ action: "comment", accountId: item.accountId, id: item.id, body }),
					)
				}
				submitLabel={t("trackers.comment")}
			/>
		</DetailArticle>
	);
}

function Browser(p: { provider: TrackerProvider; state: TrackersState; onState: (state: TrackersState) => void }) {
	const { provider, state, onState } = p;
	const t = useT();
	const formId = useId();
	const accounts = state.accounts.filter(a => a.provider === provider);
	const account = state.selected[provider] ?? accounts[0]?.id ?? "all";
	const shown = account === "all" ? accounts : accounts.filter(item => item.id === account);
	const [preset, setPreset] = useState<TrackerPreset>("assigned");
	const q = useSearch();
	const [selectedKey, setSelectedKey] = useState<string | null>(null);
	const selected = selectedKey
		? { accountId: selectedKey.split("|")[0] ?? "", id: selectedKey.slice(selectedKey.indexOf("|") + 1) }
		: null;
	const [connecting, setConnecting] = useState(false);
	const [connectBusy, setConnectBusy] = useState(false);
	const [removing, setRemoving] = useState<string | null>(null);
	const list = useTrackerLoad(
		{ action: "list", provider, account, preset, ...(q.search ? { search: q.search } : {}) },
		`${provider}|${account}|${preset}|${q.search}`,
	);
	const detail = useTrackerLoad(
		selected ? { action: "detail", accountId: selected.accountId, id: selected.id } : null,
		selected ? `${selected.accountId}|${selected.id}` : "",
	);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new provider or account starts with no item chosen.
	useEffect(() => setSelectedKey(null), [provider, account]);
	const reconnect = shown.filter(item => item.needsReconnect);
	const onFailure = (error: unknown) =>
		toastError({ title: t("trackers.writeFailed"), error: trackerErrorText(error) });
	return (
		<>
			<GithubToolbar>
				<Select
					aria-label={t(`trackers.${provider}.account`)}
					controlSize="sm"
					onChange={e =>
						void window.omp.trackers
							.command({ action: "select", provider, selected: e.target.value })
							.then(onState, onFailure)
					}
					options={[
						...(accounts.length > 1 ? [{ value: "all", label: t(`trackers.${provider}.all`) }] : []),
						...accounts.map(item => ({ value: item.id, label: item.label })),
					]}
					value={account}
				/>
				<StateTabs
					active={preset}
					ariaLabel={t("trackers.presets")}
					labelFor={id => t(`trackers.preset.${provider}.${id}`)}
					onChange={setPreset}
					values={TRACKER_PROVIDER_PRESETS[provider]}
				/>
				<SearchSubmit label={t(`trackers.${provider}.search`)} {...q.props} />
				<RefreshButton
					loading={list.loading}
					onClick={() => {
						list.reload(true);
						if (selected) detail.reload(true);
					}}
				/>
				<ActionButton onClick={() => setConnecting(true)}>{t(`trackers.${provider}.add`)}</ActionButton>
				{account !== "all" && (
					<IconButton
						icon={<Trash2 />}
						label={t("trackers.remove", { name: shown[0]?.label ?? "" })}
						onClick={() => setRemoving(account)}
					/>
				)}
			</GithubToolbar>
			{reconnect.length > 0 && (
				<Banner
					actions={<ActionButton onClick={() => setConnecting(true)}>{t("trackers.reconnect")}</ActionButton>}
					className="mx-6 mt-2"
					variant="warning"
				>
					{t("trackers.needsReconnect", { names: reconnect.map(item => item.label).join(", ") })}
				</Banner>
			)}
			{(list.data?.errors ?? [])
				.filter(error => error.type !== "auth")
				.map(error => (
					<Banner className="mx-6 mt-2" compact key={error.accountId} variant="neutral">
						{t("trackers.accountFailed", { name: error.accountLabel, reason: error.message })}
					</Banner>
				))}
			<AsyncMasterDetail
				detail={detail}
				emptyLabel={t("trackers.empty")}
				keyOf={item => `${item.accountId}|${item.id}`}
				label={t(`trackers.${provider}.list`)}
				list={list}
				listAttrs={{ "data-tracker-list": provider }}
				listFooter={
					list.data?.hasMore && (
						<li className="px-3 py-2 text-sc-xs text-(--sc-text-muted)">{t("trackers.more")}</li>
					)
				}
				onRetryDetail={() => detail.reload(true)}
				onRetryList={() => list.reload(true)}
				onSelect={setSelectedKey}
				renderDetail={(data, reloadBoth) => <ItemDetail item={data} onChanged={reloadBoth} />}
				rowOf={item => ({
					leading: <StateIcon category={item.state.category} />,
					title: item.title,
					secondary: (
						<>
							<span className="shrink-0 tabular-nums">{item.key}</span>
							<span className="min-w-0 flex-1 truncate">
								{[item.state.name, item.assignee?.name, account === "all" ? item.accountLabel : null]
									.filter(Boolean)
									.join(" · ")}
							</span>
							<span className="shrink-0">{formatTimeAgo(item.updatedAt)}</span>
						</>
					),
				})}
				rows={list.data?.items ?? []}
				selected={selectedKey}
			/>
			<FormModal
				busy={connectBusy}
				cancelVariant="ghost"
				formId={formId}
				onClose={() => setConnecting(false)}
				open={connecting}
				size="sm"
				submitLabel={t("trackers.connect")}
				title={t(`trackers.${provider}.connectTitle`)}
			>
				<TrackerConnectForm
					formId={formId}
					onBusy={setConnectBusy}
					onConnected={next => {
						setConnecting(false);
						onState(next);
					}}
					provider={provider}
				/>
			</FormModal>
			<ConfirmDialog
				confirmLabel={t("trackers.removeConfirm")}
				consequence={t("trackers.removeMessage")}
				onCancel={() => setRemoving(null)}
				onConfirm={() => {
					const id = removing;
					setRemoving(null);
					if (id) window.omp.trackers.accounts({ action: "remove", id }).then(onState, onFailure);
				}}
				open={removing !== null}
				title={t("trackers.remove", { name: accounts.find(item => item.id === removing)?.label ?? "" })}
			/>
		</>
	);
}

export function TrackerCenter({ provider }: { provider: TrackerProvider }) {
	const t = useT();
	const [state, setState] = useState<TrackersState | null>(null);
	const [error, setError] = useState<string | null>(null);
	useEffect(() => {
		let live = true;
		window.omp.trackers.command({ action: "state" }).then(
			next => live && setState(next),
			(failure: unknown) => live && setError(trackerErrorText(failure)),
		);
		return () => {
			live = false;
		};
	}, []);
	if (!state)
		return error ? (
			<p className="px-6 py-4 text-sc-sm text-(--sc-danger)" role="alert">
				{error}
			</p>
		) : (
			<ProbeSkeleton />
		);
	if (!state.accounts.some(a => a.provider === provider))
		return (
			<CenteredScroll>
				<TrackerConnectCard onConnected={setState} provider={provider} />
				<p className="px-6 text-center text-sc-md text-(--sc-text-muted)">{t("trackers.thisComputer")}</p>
			</CenteredScroll>
		);
	return <Browser onState={setState} provider={provider} state={state} />;
}

function GitlabSignIn({ onSignedIn }: { onSignedIn: () => void }) {
	const t = useT();
	const [form, setForm] = useState({ host: "gitlab.com", token: "" });
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState<unknown>(null);
	return (
		<form
			className="mx-auto flex w-full max-w-lg flex-col gap-3 px-6 py-8"
			data-gitlab-sign-in
			onSubmit={async e => {
				e.preventDefault();
				if (!form.token.trim()) return;
				setBusy(true);
				setError(null);
				try {
					await gitlab({ op: "login", host: form.host.trim(), token: form.token.trim() });
					setForm(cur => ({ ...cur, token: "" }));
					onSignedIn();
				} catch (failure) {
					setError(failure);
				} finally {
					setBusy(false);
				}
			}}
		>
			<h2 className="text-sc-lg font-semibold text-(--sc-text)">{t("gitlab.signIn.title")}</h2>
			<p className="text-sc-sm text-(--sc-text-secondary)">{t("gitlab.signIn.hint")}</p>
			<Input
				label={t("gitlab.signIn.host")}
				mono
				onChange={e => setForm(cur => ({ ...cur, host: e.target.value }))}
				value={form.host}
			/>
			<Input
				autoComplete="off"
				hint={t("gitlab.signIn.tokenHint")}
				label={t("gitlab.signIn.token")}
				onChange={e => setForm(cur => ({ ...cur, token: e.target.value }))}
				type="password"
				value={form.token}
			/>
			{error !== null && (
				<p className="text-sc-sm text-(--sc-danger)" role="alert">
					<ErrorDetail error={error} />
				</p>
			)}
			<div>
				<Button disabled={!form.token.trim() || !form.host.trim()} loading={busy} type="submit" variant="primary">
					{t("gitlab.signIn.submit")}
				</Button>
			</div>
		</form>
	);
}

function MrDetail({ mr, project, onChanged }: { mr: GitlabMrDetail; project: string; onChanged: () => void }) {
	const t = useT();
	const { busy, run } = useAction();
	const act = (id: string, request: Parameters<typeof gitlab>[0]) =>
		run(id, () => gitlab({ ...request, project }), { errorTitle: t("gitlab.actionFailed"), onFinally: onChanged });
	const open = mr.state === "opened";
	return (
		<DetailArticle
			actions={
				<>
					<ActionButton
						data-gitlab-start
						icon={<Play />}
						onClick={() =>
							startOnItem({
								name: trackerWorktreeName({ key: `mr ${mr.iid}`, title: mr.title }),
								prompt: fencedItemPrompt(
									t("gitlab.startAsk", { item: `${project}!${mr.iid}`, branch: mr.sourceBranch }),
									"GitLab merge request",
									"gitlab-item",
									mr.title,
									mr.url,
								),
							})
						}
						variant="primary"
					>
						{t("trackers.start")}
					</ActionButton>
					{open && (
						<>
							<ActionButton
								icon={<GitMerge />}
								loading={busy === "merge"}
								onClick={() => void act("merge", { op: "mr_action", iid: mr.iid, action: "merge" })}
							>
								{t("gitlab.merge")}
							</ActionButton>
							<ActionButton
								loading={busy === "approve"}
								onClick={() => void act("approve", { op: "mr_action", iid: mr.iid, action: "approve" })}
							>
								{t("gitlab.approve")}
							</ActionButton>
						</>
					)}
					{mr.state !== "merged" && (
						<ActionButton
							loading={busy === "state"}
							onClick={() =>
								void act("state", { op: "mr_action", iid: mr.iid, action: open ? "close" : "reopen" })
							}
						>
							{t(open ? "gitlab.close" : "gitlab.reopen")}
						</ActionButton>
					)}
				</>
			}
			attrs={{ "data-gitlab-mr": mr.iid }}
			body={[mr.description, t("trackers.noDescription")]}
			externalLabel={t("gitlab.openOnGitlab")}
			externalUrl={mr.url}
			meta={
				<>
					<Badge variant={open ? "success" : "muted"}>{t(`gitlab.state.${mr.state}`)}</Badge>
					{mr.draft && <Badge variant="muted">{t("gitlab.draft")}</Badge>}
					<span className="font-mono">
						{mr.sourceBranch} → {mr.targetBranch}
					</span>
					<span>{mr.author}</span>
					<span>{formatTimeAgo(mr.updatedAt)}</span>
					{mr.pipeline.status && <span>{t("gitlab.pipeline", { status: mr.pipeline.status })}</span>}
					{mr.approvedBy.length > 0 && <span>{t("gitlab.approvedBy", { names: mr.approvedBy.join(", ") })}</span>}
				</>
			}
			title={mr.title}
			titleSuffix={`!${mr.iid}`}
		>
			<CommentsSection
				ariaLabel={t("trackers.comments")}
				busy={busy === "comment"}
				comments={mr.comments.map(entry => ({ ...entry, key: entry.id }))}
				inputLabel={t("trackers.addComment")}
				onSubmit={body => act("comment", { op: "mr_comment", iid: mr.iid, body })}
				submitLabel={t("trackers.comment")}
			/>
		</DetailArticle>
	);
}

export function GitlabCenter() {
	const t = useT();
	const [project, setProject] = useState<string | undefined>();
	const [state, setState] = useState<GitlabMrState>("opened");
	const [mine, setMine] = useState<"" | "authored" | "reviewing">("");
	const q = useSearch();
	const [selected, setSelected] = useState<number | null>(null);
	const status = useGitlabLoad({ op: "status" }, "status");
	const signedIn = status.data?.signedIn === true;
	const target = project ?? status.data?.project ?? undefined;
	const list = useGitlabLoad(
		signedIn && target
			? {
					op: "mr_list",
					project: target,
					state,
					...(q.search ? { search: q.search } : {}),
					...(mine ? { mine } : {}),
				}
			: null,
		`${target}|${state}|${mine}|${q.search}`,
	);
	const detail = useGitlabLoad(
		signedIn && target && selected !== null ? { op: "mr_get", project: target, iid: selected } : null,
		`${target}|${selected}`,
	);
	if (!status.data) {
		if (!status.error) return <ProbeSkeleton />;
		const missing = status.errorCode === "glab_missing";
		return (
			<EmptyState
				actions={
					<>
						{missing && (
							<ActionButton onClick={() => openExternal(GLAB_INSTALL_URL)} variant="primary">
								{t("gitlab.install")}
							</ActionButton>
						)}
						<ActionButton onClick={() => status.reload()}>{t("prCenter.recheck")}</ActionButton>
					</>
				}
				description={missing ? t("gitlab.missingHint") : <ErrorDetail error={status.error} />}
				icon={<GitMerge />}
				title={t(missing ? "gitlab.missing" : "gitlab.statusFailed")}
			/>
		);
	}
	if (!signedIn)
		return focusedTabDevice() === undefined ? (
			<CenteredScroll>
				<GitlabSignIn onSignedIn={() => status.reload()} />
			</CenteredScroll>
		) : (
			<EmptyState description={t("gitlab.signedOutRemote")} icon={<GitMerge />} title={t("gitlab.signedOut")} />
		);
	const rate = list.data?.rate;
	return (
		<>
			<GithubToolbar>
				<ToolbarInputForm
					invalidMessage={t("gitlab.projectInvalid")}
					label={t("gitlab.project")}
					leadingIcon={<CircleDot />}
					onSubmit={value => {
						if (value && !GITLAB_PROJECT_PATTERN.test(value)) return false;
						setProject(value || undefined);
						setSelected(null);
						return true;
					}}
					placeholder={status.data.project ?? "gitlab.com/group/project"}
					submitLabel={t("github.useRepository")}
				/>
				<StateTabs
					active={state}
					ariaLabel={t("gitlab.stateFilter")}
					labelFor={id => t(`gitlab.list.${id}`)}
					onChange={setState}
					values={GITLAB_STATES}
				/>
				<Select
					aria-label={t("gitlab.mine")}
					controlSize="sm"
					onChange={e => setMine(e.target.value as typeof mine)}
					options={[
						{ value: "", label: t("gitlab.mine.all") },
						{ value: "authored", label: t("gitlab.mine.authored") },
						{ value: "reviewing", label: t("gitlab.mine.reviewing") },
					]}
					value={mine}
				/>
				<SearchSubmit className="min-w-40 flex-1" label={t("gitlab.search")} {...q.props} />
				{rate?.remaining != null && rate.limit != null && (
					<span className="text-sc-xs text-(--sc-text-muted) tabular-nums" data-gitlab-rate>
						{t("gitlab.rate", {
							remaining: rate.remaining,
							limit: rate.limit,
							time: rate.resetAt ? formatClock(rate.resetAt * 1000) : "—",
						})}
					</span>
				)}
				<RefreshButton loading={list.loading} onClick={() => list.reload()} />
			</GithubToolbar>
			{!target ? (
				<EmptyState
					className="flex-1"
					description={t("gitlab.noProjectHint")}
					icon={<GitMerge />}
					size="sm"
					title={t("gitlab.noProject")}
				/>
			) : (
				<AsyncMasterDetail
					detail={detail}
					emptyLabel={t("gitlab.empty")}
					keyOf={mr => mr.iid}
					label={t("gitlab.list")}
					list={list}
					listAttrs={{ "data-gitlab-list": true }}
					onSelect={setSelected}
					renderDetail={(data, reloadBoth) => <MrDetail mr={data} onChanged={reloadBoth} project={target} />}
					rowOf={mr => ({
						leading: (
							<GitMerge
								aria-hidden
								className={`size-(--sc-icon-sm) shrink-0 ${mr.state === "opened" ? "text-(--sc-success)" : "text-(--sc-text-subtle)"}`}
							/>
						),
						title: mr.draft ? `${t("gitlab.draft")}: ${mr.title}` : mr.title,
						secondary: (
							<>
								<span className="shrink-0 tabular-nums">!{mr.iid}</span>
								<span className="min-w-0 flex-1 truncate">{mr.author}</span>
								<span className="shrink-0">{formatTimeAgo(mr.updatedAt)}</span>
							</>
						),
					})}
					rows={list.data?.items ?? []}
					selected={selected}
				/>
			)}
		</>
	);
}
