/**
 * Two ways to a home repo, and nothing else: connect a private GitHub repository or create one. Without a GitHub
 * sign-in the app's own sign-in takes their place and the chosen way goes on after it. The native service refuses a
 * public repository; the page says so where it was picked.
 */
import { ArrowLeft, GitBranchPlus, Link2, Lock } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import type { HomeRepository } from "../../../shared/home-repo";
import { isImeKeyEvent } from "../../lib/ime";
import { fill, useHomeWords } from "../../locales/home-repo";
import { useGithubAuthStore } from "../../stores/github-auth";
import { homeError, readHome, useHomeRepoStore } from "../../stores/home-repo";
import { Button, IconButton, InlineNotice, Input, ListRow, SearchField } from "../common";
import { GithubSignIn } from "../onboarding/GithubSignIn";
import { errorText, mayManage } from "./home-actions";
import { Rows } from "./Rows";

const REPOSITORY = /^[\w.-]+\/[\w.-]+$/;
type Way = "connect" | "create";

export function HomeOnboarding() {
	const words = useHomeWords();
	const [way, setWay] = useState<Way | null>(null);
	const [signIn, setSignIn] = useState(false);
	const [failure, setFailure] = useState<unknown>(null);
	const [busy, setBusy] = useState(false);
	const authenticated = useGithubAuthStore(state => state.state.status?.authenticated === true);
	const allowed = mayManage();

	const failed = (error: unknown) => {
		if (homeError(error) === "auth_required") {
			// The sign-in may have run out since it was last checked.
			void useGithubAuthStore.getState().refresh(true);
			setSignIn(true);
			setFailure(null);
		} else setFailure(error);
	};
	const submit = async (repository: string) => {
		if (!way || busy || !repository) return;
		setBusy(true);
		setFailure(null);
		try {
			await useHomeRepoStore.getState().manage({ op: way, repository });
		} catch (error) {
			failed(error);
		} finally {
			setBusy(false);
		}
	};
	const refusal = (error: unknown) => {
		const code = homeError(error);
		if (way === "connect" && code === "forbidden") return words.publicBlocked;
		if (way === "create" && code === "remote_rejected") return words.nameTaken;
		return errorText(words, error);
	};

	let body: ReactNode;
	if (way && signIn)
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
	else if (way === "connect") body = <RepositoryPicker busy={busy} onFailed={failed} onPick={submit} />;
	else if (way === "create") body = <CreateForm busy={busy} onSubmit={submit} />;
	else
		body = (
			<div className="flex flex-col gap-2">
				<Button
					data-home-connect
					disabled={!allowed}
					disabledReason={allowed ? undefined : words.offlineReadOnly}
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
					disabledReason={allowed ? undefined : words.offlineReadOnly}
					icon={<GitBranchPlus />}
					onClick={() => setWay("create")}
					size="lg"
				>
					{words.create}
				</Button>
			</div>
		);

	return (
		<div
			className="flex min-h-0 flex-1 items-center justify-center overflow-y-auto p-4"
			data-home-onboarding={way ?? ""}
		>
			<div className="flex w-full max-w-sm flex-col gap-2">
				{way && (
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
				{failure !== null && <InlineNotice live title={refusal(failure)} tone="danger" />}
				{body}
			</div>
		</div>
	);
}

function RepositoryPicker({
	busy,
	onPick,
	onFailed,
}: {
	busy: boolean;
	onPick: (repository: string) => Promise<void>;
	onFailed: (error: unknown) => void;
}) {
	const words = useHomeWords();
	const [query, setQuery] = useState("");
	const [picked, setPicked] = useState<string | null>(null);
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
		setPicked(repository);
		void onPick(repository);
	};
	return (
		<>
			<SearchField
				autoFocus
				controlSize="sm"
				label={words.pickSearch}
				onValueChange={setQuery}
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
						meta={busy && picked === repository ? words.connecting : undefined}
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
