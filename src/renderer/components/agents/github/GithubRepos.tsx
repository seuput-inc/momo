import { Download, FolderOpen, GitFork, Plus, Star } from "lucide-react";
import { useState } from "react";
import { GITHUB_REPO_NAME_PATTERN, GITHUB_REPO_PATTERN, type GithubVisibility } from "../../../../shared/github";
import { formatTimeAgo } from "../../../lib/format";
import { github, useGithubLoad } from "../../../lib/github";
import { useT } from "../../../lib/i18n";
import { pickWorkspaceDirectory } from "../../../lib/workspace-dirs";
import { focusedTabDevice } from "../../../stores/remote";
import { Badge, ConfirmDialog, IconButton, Input, Select } from "../../common";
import {
	ActionButton,
	AsyncMasterDetail,
	DetailArticle,
	FormModal,
	joinSegmentPath,
	MetaGrid,
	RefreshButton,
	ToolbarInputForm,
	tOptions,
} from "../shared";
import { type GithubSectionProps, GithubToolbar, useGithubMutation } from "./shared";

const VISIBILITIES: GithubVisibility[] = ["private", "public", "internal"];

/** `OWNER/NAME`, `https://<host>/OWNER/NAME(.git)` or `git@<host>:OWNER/NAME(.git)` -> `{ repo, host? }` or null. */
export function parseRepoInput(input: string): { repo: string; host?: string } | null {
	const text = input
		.trim()
		.replace(/\.git$/, "")
		.replace(/\/+$/, "");
	if (GITHUB_REPO_PATTERN.test(text)) return { repo: text };
	const match = /^(?:https?:\/\/([^/\s]+)\/|git@([^:\s]+):)([^/\s]+\/[^/\s]+)$/.exec(text);
	const host = match?.[1] ?? match?.[2];
	if (!host || !match?.[3] || !GITHUB_REPO_PATTERN.test(match[3])) return null;
	return host === "github.com" ? { repo: match[3] } : { repo: match[3], host };
}

export function CloneDialog(p: {
	repo?: string;
	host: string | undefined;
	onClose: () => void;
	onCloned?: (path: string) => void;
}) {
	const t = useT();
	const { busy, run } = useGithubMutation();
	const [source, setSource] = useState("");
	const [destination, setDestination] = useState("");
	const named = p.repo === undefined ? parseRepoInput(source) : { repo: p.repo, host: p.host };
	const repo = named?.repo ?? "";
	const absolute = /^(\/|[A-Za-z]:[\\/]|\\\\)/.test(destination.trim());
	const choose = async () => {
		const parent = await pickWorkspaceDirectory({ title: t("github.repos.cloneInto"), device: focusedTabDevice() });
		if (parent) setDestination(joinSegmentPath(parent, repo.split("/")[1] || "repository"));
	};
	return (
		<FormModal
			busy={busy === "clone"}
			formId="github-clone"
			onClose={p.onClose}
			onSubmit={() => {
				if (!absolute || !named) return;
				void run(
					"clone",
					async () => {
						const { path } = await github({
							...(named.host === undefined ? {} : { host: named.host }),
							repo: named.repo,
							op: "repo_clone",
							destination: destination.trim(),
						});
						if (path) p.onCloned?.(path);
					},
					{ success: t("github.repos.cloned"), onSuccess: p.onClose },
				);
			}}
			open
			submitDisabled={!absolute || !named}
			submitLabel={t("github.repos.clone")}
			title={p.repo === undefined ? t("github.repos.cloneAny") : t("github.repos.cloneTitle", { repo })}
		>
			{p.repo === undefined && (
				<Input
					autoFocus
					error={source.trim() && !named ? t("github.repos.sourceInvalid") : undefined}
					hint={t("github.repos.sourceHint")}
					label={t("github.repos.source")}
					mono
					onChange={e => setSource(e.target.value)}
					value={source}
				/>
			)}
			<Input
				autoFocus={p.repo !== undefined}
				error={destination.trim() && !absolute ? t("github.repos.destinationAbsolute") : undefined}
				hint={t("github.repos.destinationHint")}
				label={t("github.repos.destination")}
				mono
				onChange={e => setDestination(e.target.value)}
				trailing={
					<IconButton
						disabled={!named}
						icon={<FolderOpen />}
						label={t("github.repos.chooseFolder")}
						onClick={() => void choose()}
						size="sm"
					/>
				}
				value={destination}
			/>
		</FormModal>
	);
}

function CreateDialog(p: { host: string | undefined; onClose: () => void; onCreated: () => void }) {
	const t = useT();
	const { busy, run } = useGithubMutation();
	const [name, setName] = useState("");
	const [description, setDescription] = useState("");
	const [visibility, setVisibility] = useState<GithubVisibility | "">("");
	const validName = GITHUB_REPO_NAME_PATTERN.test(name.trim()) || GITHUB_REPO_PATTERN.test(name.trim());
	return (
		<FormModal
			busy={busy === "create"}
			formId="github-repo-create"
			onClose={p.onClose}
			onSubmit={() => {
				if (!validName || !visibility) return;
				void run(
					"create",
					() =>
						github({
							host: p.host,
							op: "repo_create",
							name: name.trim(),
							visibility,
							description: description.trim(),
						}),
					{
						success: t("github.repos.created"),
						onSuccess: () => {
							p.onCreated();
							p.onClose();
						},
					},
				);
			}}
			open
			submitDisabled={!validName || !visibility}
			submitLabel={t("github.repos.create")}
			title={t("github.repos.newTitle")}
		>
			<Input
				autoFocus
				error={name.trim() && !validName ? t("github.repos.nameInvalid") : undefined}
				hint={t("github.repos.nameHint")}
				label={t("github.repos.name")}
				mono
				onChange={e => setName(e.target.value)}
				value={name}
			/>
			<Input
				label={t("github.repos.description")}
				onChange={e => setDescription(e.target.value)}
				value={description}
			/>
			<Select
				label={t("github.repos.visibility")}
				onChange={e => setVisibility(e.target.value as GithubVisibility | "")}
				options={[
					{ value: "", label: t("github.repos.visibilityChoose"), disabled: true },
					...tOptions(t, "github.repos.visibility", VISIBILITIES),
				]}
				value={visibility}
			/>
		</FormModal>
	);
}

export function GithubRepos({
	target,
	targetKey,
	onUse,
}: Pick<GithubSectionProps, "target" | "targetKey"> & { onUse: (repo: string) => void }) {
	const t = useT();
	const host = target.host;
	const [owner, setOwner] = useState("");
	const [selected, setSelected] = useState<string | null>(null);
	const [creating, setCreating] = useState(false);
	const [cloning, setCloning] = useState(false);
	const [forking, setForking] = useState(false);
	const { busy, run } = useGithubMutation();
	const list = useGithubLoad({ host, op: "repo_list", owner: owner || undefined }, `${targetKey}|${owner}`);
	const detail = useGithubLoad(selected ? { host, repo: selected, op: "repo_get" } : null, `${targetKey}|${selected}`);
	const repo = detail.data;
	return (
		<>
			<GithubToolbar>
				<ToolbarInputForm
					className="flex items-center gap-2"
					label={t("github.repos.owner")}
					onSubmit={v => {
						setOwner(v);
						setSelected(null);
					}}
					placeholder={t("github.repos.ownerPlaceholder")}
					submitLabel={t("github.repos.show")}
				/>
				<ActionButton icon={<Plus />} onClick={() => setCreating(true)}>
					{t("github.repos.new")}
				</ActionButton>
				<RefreshButton className="ml-auto" loading={list.loading} onClick={list.reload} />
			</GithubToolbar>
			<AsyncMasterDetail
				detail={detail}
				emptyLabel={t("github.repos.empty")}
				keyOf={item => item.nameWithOwner}
				label={t("github.repos.list")}
				list={list}
				onSelect={setSelected}
				renderDetail={data => (
					<DetailArticle
						actions={
							<>
								<ActionButton icon={<Download />} onClick={() => setCloning(true)}>
									{t("github.repos.clone")}
								</ActionButton>
								<ActionButton icon={<GitFork />} loading={busy === "fork"} onClick={() => setForking(true)}>
									{t("github.repos.fork")}
								</ActionButton>
								<ActionButton onClick={() => onUse(data.nameWithOwner)}>{t("github.repos.use")}</ActionButton>
							</>
						}
						attrs={{ "data-github-repo": data.nameWithOwner }}
						beforeActions={
							data.description && <p className="text-sc-md text-(--sc-text-secondary)">{data.description}</p>
						}
						externalUrl={data.url}
						title={data.nameWithOwner}
						titleClassName="font-mono"
					>
						<MetaGrid
							rows={[
								[t("github.repos.visibility"), data.visibility],
								[t("github.repos.defaultBranch"), data.defaultBranch || "—", "font-mono"],
								[t("github.repos.license"), data.license || "—"],
								[t("github.repos.homepage"), data.homepage || "—", "truncate"],
								["SSH", data.sshUrl, "truncate font-mono"],
								[t("github.repos.updated"), formatTimeAgo(data.updatedAt)],
							]}
						/>
					</DetailArticle>
				)}
				rowOf={item => ({
					description: item.description || undefined,
					leading: item.isFork ? (
						<GitFork aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
					) : undefined,
					meta: <Badge variant="muted">{item.visibility}</Badge>,
					title: <span className="font-mono">{item.nameWithOwner}</span>,
					secondary: (
						<>
							<span className="flex shrink-0 items-center gap-0.5 tabular-nums">
								<Star aria-hidden className="size-3" />
								{item.stars}
							</span>
							<span className="shrink-0">{formatTimeAgo(item.updatedAt)}</span>
						</>
					),
				})}
				rows={list.data ?? []}
				selected={selected}
			/>
			{creating && <CreateDialog host={host} onClose={() => setCreating(false)} onCreated={list.reload} />}
			{cloning && repo && <CloneDialog host={host} onClose={() => setCloning(false)} repo={repo.nameWithOwner} />}
			<ConfirmDialog
				busy={busy === "fork"}
				confirmLabel={t("github.repos.fork")}
				consequence={t("github.repos.forkConfirm", { repo: repo?.nameWithOwner ?? "" })}
				onCancel={() => setForking(false)}
				onConfirm={() => {
					if (!repo) return;
					void run("fork", () => github({ host, repo: repo.nameWithOwner, op: "repo_fork" }), {
						success: t("github.repos.forked"),
						onSuccess: list.reload,
						onFinally: () => setForking(false),
					});
				}}
				open={forking && repo !== null}
				title={t("github.repos.forkTitle")}
			/>
		</>
	);
}
