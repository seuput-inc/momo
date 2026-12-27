/**
 * A paired computer may have chosen the repository already. Otherwise, connect a private GitHub repository or
 * create one. The native service checks the repository and resumes a pending connection after GitHub sign-in.
 */
import { ArrowLeft, GitBranchPlus, Link2, Lock } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { githubLoginLive } from "../../../shared/github-auth";
import type { HomeOpening, HomeRepository } from "../../../shared/home-repo";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { fill, useHomeWords } from "../../locales/home-repo";
import { useGithubAuthStore } from "../../stores/github-auth";
import { homeBlocked, homeError, readHome, useHomeRepoStore } from "../../stores/home-repo";
import { Banner, Button, IconButton, InlineNotice, Input, ListRow, SearchField } from "../common";
import { GithubSignIn } from "../onboarding/GithubSignIn";
import { BlockedFiles } from "./BlockedFiles";
import { errorText, mayConnect } from "./home-actions";
import { Rows } from "./Rows";

const REPOSITORY = /^[\w.-]+\/[\w.-]+$/;
type Way = "connect" | "create";

/** The old workspace remains usable while the native service verifies a replacement. */
export function PendingHome({ repository }: { repository: string }) {
	const words = useHomeWords();
	const t = useT();
	const { status, flow, error } = useGithubAuthStore(state => state.state);
	const run = useGithubAuthStore(state => state.run);
	useEffect(() => void useGithubAuthStore.getState().refresh(true), []);
	const account = status?.authenticated ? (status.login ?? "") : null;
	useEffect(() => {
		if (account !== null) void useHomeRepoStore.getState().refresh();
	}, [account]);
	// Use the full sign-in for installation, device codes, retries and switching accounts.
	const details =
		status?.installed === false || account !== null || error || githubLoginLive(flow) || flow?.state === "failed";
	return (
		<div className="flex min-w-0 flex-col gap-2" data-home-pending>
			<Banner
				actions={
					!details && (
						<Button
							data-testid="github-sign-in-start"
							onClick={() => void run(api => api.startLogin(), t("githubAuth.actionFailed"))}
							size="sm"
							variant="primary"
						>
							{t("githubAuth.signIn")}
						</Button>
					)
				}
				compact
				icon={<Lock />}
				live
				variant="neutral"
			>
				<span className="wrap-anywhere">{fill(words.autoConnectPending, { name: repository })}</span>
			</Banner>
			{details && <GithubSignIn framed={false} />}
		</div>
	);
}

export function HomeOnboarding() {
	const words = useHomeWords();
	const [way, setWay] = useState<Way | null>(null);
	const [signIn, setSignIn] = useState(false);
	const [failure, setFailure] = useState<{ error: unknown; request?: HomeOpening } | null>(null);
	const [busy, setBusy] = useState(false);
	const authenticated = useGithubAuthStore(state => state.state.status?.authenticated === true);
	const allowed = mayConnect();
	const pending = useHomeRepoStore(state => state.pendingRepository);
	const blocked = homeBlocked(failure?.error);
	const source = failure?.request?.op === "connect" ? failure.request.repository : null;

	const failed = (error: unknown, request?: HomeOpening) => {
		if (homeError(error) === "auth_required") {
			// The sign-in may have run out since it was last checked.
			void useGithubAuthStore.getState().refresh(true);
			setSignIn(true);
			setFailure(null);
		} else setFailure({ error, request });
	};
	const submit = async (repository: string, op: HomeOpening["op"] | null = way) => {
		if (!allowed || !op || busy || !repository) return;
		const request = { op, repository };
		setBusy(true);
		if (op !== "organize") setFailure(null);
		try {
			await useHomeRepoStore.getState().manage(request);
			// A successful copy consumes this offer even if the status read needs a retry.
			setFailure(null);
		} catch (error) {
			failed(error, request);
		} finally {
			setBusy(false);
		}
	};
	const refusal = (error: unknown) => {
		const code = homeError(error);
		if (source && code === "forbidden") return words.publicBlocked;
		if (way === "create" && code === "remote_rejected") return words.nameTaken;
		return errorText(words, error);
	};

	let body: ReactNode;
	if (allowed && pending) body = <PendingHome repository={pending} />;
	else if (way && signIn)
		body = (
			<div className="flex flex-col gap-2" data-home-sign-in>
				{authenticated && (
					<Button onClick={() => setSignIn(false)} variant="primary">
						{words.retry}
					</Button>
				)}
				<GithubSignIn onSignedIn={() => setSignIn(false)} />
			</div>
		);
	else if (way === "connect")
		body = <RepositoryPicker busy={busy} onEdit={() => setFailure(null)} onFailed={failed} onPick={submit} />;
	else if (way === "create") body = <CreateForm busy={busy} onSubmit={submit} />;
	else
		body = (
			<div className="flex flex-col gap-2">
				<Button
					data-home-connect
					disabled={!allowed}
					disabledReason={allowed ? undefined : words.computerOnly}
					icon={<Link2 />}
					onClick={() => setWay("connect")}
					size="lg"
					variant="primary"
				>
					{words.connect}
				</Button>
				<Button
					data-home-create
					disabled={!allowed}
					disabledReason={allowed ? undefined : words.computerOnly}
					icon={<GitBranchPlus />}
					onClick={() => setWay("create")}
					size="lg"
				>
					{words.create}
				</Button>
			</div>
		);

	return (
		<div className="flex min-h-0 flex-1 justify-center overflow-y-auto p-4" data-home-onboarding={way ?? ""}>
			<div className="my-auto flex w-full min-w-0 max-w-sm flex-col gap-2">
				{!pending && way && (
					<div className="flex items-center gap-1">
						<IconButton
							disabled={busy}
							icon={<ArrowLeft />}
							label={words.back}
							onClick={() => {
								setWay(null);
								setSignIn(false);
								setFailure(null);
							}}
							size="sm"
						/>
						<h2 className="min-w-0 flex-1 truncate text-sc-md font-medium">
							{way === "connect" ? words.pick : words.create}
						</h2>
						<Lock
							aria-label={words.onlyPrivate}
							className="size-(--sc-icon-sm) text-(--sc-text-muted)"
							role="img"
						/>
					</div>
				)}
				{!pending &&
					failure !== null &&
					(blocked ? (
						<BlockedFiles blocked={blocked} />
					) : (
						<InlineNotice live title={refusal(failure.error)} tone="danger" />
					))}
				{!pending && allowed && blocked && source && (
					<Button
						aria-description={source}
						data-home-organize
						icon={<GitBranchPlus />}
						loading={busy}
						onClick={() => void submit(source, "organize")}
						size="sm"
						variant="primary"
						wrap
					>
						{words.organize}
					</Button>
				)}
				{body}
			</div>
		</div>
	);
}

function RepositoryPicker({
	busy,
	onEdit,
	onPick,
	onFailed,
}: {
	busy: boolean;
	onEdit: () => void;
	onPick: (repository: string) => Promise<void>;
	onFailed: (error: unknown) => void;
}) {
	const words = useHomeWords();
	const [query, setQuery] = useState("");
	const [found, setFound] = useState<{ repositories: HomeRepository[]; page: number; hasMore: boolean } | null>(null);
	const [reading, setReading] = useState(false);
	const alive = useRef(true);
	const failedRef = useRef(onFailed);
	failedRef.current = onFailed;
	const load = async (page: number) => {
		setReading(true);
		try {
			const { repositories, hasMore } = await readHome({ op: "repositories", page });
			if (alive.current)
				setFound(last => ({
					repositories: page === 1 ? repositories : [...(last?.repositories ?? []), ...repositories],
					page,
					hasMore,
				}));
		} catch (error) {
			if (!alive.current) return;
			failedRef.current(error);
			setFound(last => last ?? { repositories: [], page: 0, hasMore: true });
		} finally {
			if (alive.current) setReading(false);
		}
	};
	const loadRef = useRef(load);
	loadRef.current = load;
	useEffect(() => {
		alive.current = true;
		void loadRef.current(1);
		return () => {
			alive.current = false;
		};
	}, []);
	const typed = query.trim();
	const rows = (found?.repositories ?? []).filter(({ repository }) =>
		repository.toLowerCase().includes(typed.toLowerCase()),
	);
	const pick = (repository: string) => {
		// Keep the exact source visible when the firewall refuses the selected row.
		setQuery(repository);
		void onPick(repository);
	};
	return (
		<>
			<SearchField
				autoFocus
				controlSize="sm"
				disabled={busy}
				label={words.pickSearch}
				onValueChange={value => {
					onEdit();
					setQuery(value);
				}}
				placeholder={words.pickSearch}
				value={query}
			/>
			<div aria-busy={reading} className="max-h-80 overflow-y-auto" data-home-repositories>
				{!found && <Rows count={5} />}
				{rows.map(({ id, repository }) => (
					<ListRow
						disabled={busy}
						key={id}
						leading={<Lock aria-hidden className="size-(--sc-icon-sm)" />}
						meta={busy && typed === repository ? words.connecting : undefined}
						onClick={() => pick(repository)}
						size="sm"
						title={repository}
					/>
				))}
				{/* A repository beyond the pages read so far, or a public one: the service answers for it. */}
				{REPOSITORY.test(typed) && !rows.some(row => row.repository.toLowerCase() === typed.toLowerCase()) && (
					<ListRow
						disabled={busy}
						leading={<Link2 aria-hidden className="size-(--sc-icon-sm)" />}
						meta={busy ? words.connecting : undefined}
						onClick={() => pick(typed)}
						size="sm"
						title={fill(words.connectNamed, { name: typed })}
					/>
				)}
				{found && rows.length === 0 && !REPOSITORY.test(typed) && (
					<p className="px-2 py-1 text-sc-sm text-(--sc-text-muted)">{words.pickEmpty}</p>
				)}
				{found?.hasMore && (
					<Button
						className="w-full"
						disabled={busy}
						loading={reading}
						onClick={() => void load(found.page + 1)}
						size="sm"
						variant="ghost"
					>
						{words.more}
					</Button>
				)}
			</div>
		</>
	);
}

function CreateForm({ busy, onSubmit }: { busy: boolean; onSubmit: (repository: string) => Promise<void> }) {
	const words = useHomeWords();
	const [name, setName] = useState("home");
	const valid = /^(?:[\w.-]+\/)?[\w.-]+$/.test(name.trim());
	const submit = () => {
		if (valid) void onSubmit(name.trim());
	};
	return (
		<div className="flex items-end gap-2">
			<div className="min-w-0 flex-1">
				<Input
					aria-label={words.name}
					autoFocus
					mono
					onChange={event => setName(event.target.value)}
					onKeyDown={event => {
						if (event.key === "Enter" && !isImeKeyEvent(event)) submit();
					}}
					placeholder={words.name}
					value={name}
				/>
			</div>
			<Button disabled={!valid} loading={busy} onClick={submit} variant="primary">
				{busy ? words.creating : words.createAction}
			</Button>
		</div>
	);
}
