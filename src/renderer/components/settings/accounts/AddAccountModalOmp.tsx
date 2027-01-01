/**
 * The add-account dialog's OMP step: stock's sign-in providers, listed and connected inside the dialog.
 *
 * Stock's `login` only runs in an omp process, and an OMP account's credentials live in its own agent folder, so the
 * sign-in needs an omp started on the new account. The first pick adds the account and opens a session for it that
 * stays off the tab strip (`background`, a chat with no run and so no sidebar row); the provider list, the sign-in
 * panel and Claude's subscription-or-key choice are the Settings ones, pointed at that session. The session closes
 * with the step. Leaving before a provider is connected removes the account again: nothing was added.
 */

import { type RefObject, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { RegisteredAccount } from "../../../../shared/accounts";
import type { ProviderInfo } from "../../../../shared/rpc-types";
import { errorDetail } from "../../../lib/error-detail";
import { translate, useT } from "../../../lib/i18n";
import { createTabRpc } from "../../../lib/tab-rpc";
import type { useAccountsStore as localAccountsStore } from "../../../stores/accounts";
import { useModelStore } from "../../../stores/model";
import { useFocusedTabDevice } from "../../../stores/remote";
import type { SessionStore } from "../../../stores/session";
import {
	isSessionReplaced,
	releaseSessionRuntime,
	SessionRuntimeProvider,
	sessionRuntimeStore,
	useTabSessionRuntime,
} from "../../../stores/session-runtime-context";
import { tabReady } from "../../../stores/tab-ready-gate";
import { ensureTabRuntime } from "../../../stores/tab-runtime";
import { offStripTabId, useTabsStore } from "../../../stores/tabs";
import { useUsageOverviewStore } from "../../../stores/usage-overview";
import { Banner, LinkButton } from "../../common";
import { useProviderConnection } from "../providers/ClaudeConnection";
import type { ProviderCatalog } from "../providers/ProviderList";
import { type ProviderLogin, ProviderLoginPanel } from "../providers/ProviderLogin";
import { ProviderPicker } from "../providers/ProviderPicker";
import { STARTER_PROVIDERS } from "../providers/provider-catalog";
import { shortProviderName } from "../providers/provider-groups";

/** What the step holds until it ends: the account it added and the session its sign-in runs in. */
interface Held {
	account?: RegisteredAccount;
	tabId?: string;
	/** The account stays: a provider was connected, or the person added it without one. */
	kept?: boolean;
}

const NO_LOGIN: ProviderLogin["state"] = {
	providerId: null,
	running: false,
	since: 0,
	link: null,
	prompt: null,
	progress: null,
	error: null,
	resumed: false,
};

function signInRoster(providers: readonly Pick<ProviderInfo, "id" | "name">[]): ProviderInfo[] {
	return providers.map(({ id, name }) => ({
		id,
		name,
		authenticated: false,
		loginAvailable: true,
		disabled: false,
		modelCount: 0,
	}));
}

/** A catalog that is only a list: what the picker shows before the account's own omp answers. */
function rosterCatalog(providers: ProviderInfo[]): ProviderCatalog {
	return {
		providers,
		customConfigs: [],
		options: null,
		loading: false,
		error: null,
		configError: null,
		refreshPending: false,
		sidecarReady: true,
		loginReady: true,
		load: async () => undefined,
	};
}

/** Local sign-in starts on the isolated account. A paired host still selects through its tab RPC. */
async function openOmpSignInTab(held: RefObject<Held>, account: RegisteredAccount, device?: string): Promise<string> {
	const model = account.cachedModels[0];
	const failed = () => new Error(translate("accounts.wizard.addFailed"));
	if (!model) throw failed();
	const spawned = await window.omp.tabs.spawn({
		tabId: offStripTabId(),
		kind: "chat",
		background: true,
		...(device === undefined ? { ompSignInAccountId: account.id } : { device }),
	});
	const tabId = spawned?.tabId;
	if (!tabId) throw failed();
	// Cleanup must be able to close the tab even while the first status is outstanding.
	if (held.current.account !== account) {
		await closeOmpSignInTab(tabId);
		throw failed();
	}
	held.current.tabId = tabId;
	const runtime = ensureTabRuntime(tabId);
	try {
		// Spawn can answer before the first TAB_STATUS. Never overwrite a status that won the race.
		const tabs = useTabsStore.getState();
		if (!tabs.tabs.some(tab => tab.id === tabId)) {
			tabs.applyTabStatus({ tabId, device, cwd: spawned.cwd ?? "", kind: "chat", status: "starting" });
		}
		if (device !== undefined) {
			const selection = { accountId: account.id, modelId: model.id, subProvider: model.subProvider ?? null };
			const reply = await createTabRpc(runtime.command).command({
				type: "set_model",
				provider: model.subProvider ?? model.provider,
				...selection,
			});
			// The switch replaces the tab's session: the answer of the old one is not a refusal.
			if (!reply.success && !isSessionReplaced(reply)) throw reply.error ? new Error(reply.error) : failed();
		}
		await tabReady(tabId);
		// The gate also releases on failure, close and timeout. A stale host may have ignored the binding.
		if (device === undefined) {
			const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
			if (tab?.status !== "ready" || tab.accountId !== account.id) {
				const reason = sessionRuntimeStore<SessionStore>(tabId, "session")?.getState().sidecarError;
				throw reason ? new Error(reason) : failed();
			}
		}
	} catch (cause) {
		if (held.current.tabId === tabId) {
			held.current.tabId = undefined;
			await closeOmpSignInTab(tabId);
		}
		throw cause;
	}
	return tabId;
}

async function closeOmpSignInTab(tabId: string): Promise<void> {
	try {
		if (useTabsStore.getState().tabs.some(tab => tab.id === tabId)) await useTabsStore.getState().closeTab(tabId);
		else {
			await window.omp.tabs.close(tabId);
			releaseSessionRuntime(tabId);
		}
	} catch {
		// The session ends with the app at the latest; nothing of it shows.
	}
}

export interface AddAccountOmpStepProps {
	accountsStore: typeof localAccountsStore;
	/** The paired host the dialog adds the account on; absent = this computer. */
	device?: string;
	/** The account is added: a provider was connected in it, or the person added it without one. */
	onAdded: (account: RegisteredAccount) => void;
}

export function AddAccountOmpStep({ accountsStore: useAccountsStore, device, onAdded }: AddAccountOmpStepProps) {
	const t = useT();
	const addOmp = useAccountsStore(state => state.addOmp);
	const removeAccount = useAccountsStore(state => state.removeAccount);
	const loadAccounts = useAccountsStore(state => state.load);
	const focusedDevice = useFocusedTabDevice();
	const focusedProviders = useModelStore(state => state.providers);
	const [installed, setInstalled] = useState<ProviderInfo[]>();
	const initialRoster = useMemo(
		() =>
			focusedDevice === device && focusedProviders.length
				? signInRoster(focusedProviders.filter(provider => provider.loginAvailable))
				: [...STARTER_PROVIDERS],
		[device, focusedDevice, focusedProviders],
	);
	useEffect(() => {
		let live = true;
		// The selected host's installed omp can list sign-ins even when its focused tab runs a CLI.
		void window.omp.models
			?.listProviders(device, { rosterOnly: true })
			.then(({ options }) => {
				if (live && options.loginProviders) setInstalled(signInRoster(options.loginProviders));
			})
			.catch(() => undefined);
		return () => {
			live = false;
		};
	}, [device]);
	const roster = installed ?? initialRoster;
	const [session, setSession] = useState<{
		account: RegisteredAccount;
		tabId: string;
		providers: ProviderInfo[];
	} | null>(null);
	const [pick, setPick] = useState<{ providerId: string; turn: number } | null>(null);
	const [preparing, setPreparing] = useState<string | null>(null);
	const [error, setError] = useState<string | null>(null);
	const held = useRef<Held>({});
	const mounted = useRef(true);
	const runtime = useTabSessionRuntime(session?.tabId ?? null);

	/** Ends the step's session and, unless the account stays, takes the account back out. */
	const release = useCallback(async () => {
		const { tabId, account, kept } = held.current;
		held.current = kept ? { kept } : {};
		if (tabId) await closeOmpSignInTab(tabId);
		if (account && !kept) await removeAccount(account.id).catch(() => undefined);
	}, [removeAccount]);

	useEffect(() => {
		mounted.current = true;
		return () => {
			mounted.current = false;
			void release();
		};
	}, [release]);

	const ensureAccount = useCallback(async (): Promise<RegisteredAccount> => {
		if (held.current.account) return held.current.account;
		const added = await addOmp({ label: "OMP", mode: "isolated" });
		if (!added.ok || !added.account) throw new Error(added.error ?? t("accounts.wizard.addFailed"));
		held.current.account = added.account;
		return added.account;
	}, [addOmp, t]);

	const finish = useCallback(
		async (account: RegisteredAccount) => {
			held.current.kept = true;
			void release();
			if (mounted.current) onAdded(account);
			// The registry owns discovery after the temporary sign-in session closes.
			// The account already has its curated models, even if this request fails.
			const api = device === undefined ? window.omp.accounts : window.omp.accountTarget?.(device).accounts;
			void api
				?.verify({ id: account.id, modelsOnly: true })
				.then(() => loadAccounts(true))
				.catch(() => undefined);
			const usage = useUsageOverviewStore.getState();
			if (usage.device === device) void usage.autoRefresh();
		},
		[device, loadAccounts, onAdded, release],
	);

	/** A pick from the list: the account and its session come with the first one, then the sign-in starts in it. */
	const begin = useCallback(
		async (providerId: string): Promise<boolean> => {
			if (preparing !== null) return false;
			setPreparing(providerId);
			setError(null);
			try {
				const account = await ensureAccount();
				if (!mounted.current) {
					await release();
					return false;
				}
				const tabId = held.current.tabId ?? (await openOmpSignInTab(held, account, device));
				if (!mounted.current) return false;
				const reply = await createTabRpc(ensureTabRuntime(tabId).command).getLoginProviders();
				if (!reply.success) throw new Error(reply.error);
				const { providers } = reply.data as { providers: { id: string; name: string; available?: boolean }[] };
				const supported = signInRoster(providers.filter(row => row.available !== false));
				if (!mounted.current) return false;
				setSession({ account, tabId, providers: supported });
				if (!supported.some(provider => provider.id === providerId)) {
					setError(t("accounts.wizard.loginUnavailable"));
					return false;
				}
				setPick(previous => ({ providerId, turn: (previous?.turn ?? 0) + 1 }));
				return true;
			} catch (cause) {
				if (mounted.current) setError(errorDetail(cause));
				else await release();
				return false;
			} finally {
				if (mounted.current) setPreparing(null);
			}
		},
		[device, ensureAccount, preparing, release, t],
	);

	const addWithoutSignIn = async () => {
		if (preparing !== null) return;
		setPreparing("");
		setError(null);
		try {
			await finish(await ensureAccount());
		} catch (cause) {
			if (mounted.current) setError(errorDetail(cause));
		} finally {
			if (mounted.current) setPreparing(null);
		}
	};

	const signIn = session && (
		<OmpSignIn
			key={session.tabId}
			accountId={session.account.id}
			device={device}
			onConnected={() => finish(session.account)}
			onPick={begin}
			pick={pick}
			preparing={preparing}
			roster={session.providers}
		/>
	);

	return (
		<div className="flex flex-col gap-3" data-add-account-step="omp">
			{error && (
				<Banner live variant="danger">
					{error}
				</Banner>
			)}
			{session ? (
				<SessionRuntimeProvider runtime={runtime ?? ensureTabRuntime(session.tabId)}>
					{signIn}
				</SessionRuntimeProvider>
			) : (
				<ProviderPicker
					autoFocusSearch
					busyProvider={preparing}
					catalog={rosterCatalog(roster)}
					login={{
						state: NO_LOGIN,
						busy: preparing !== null,
						start: begin,
						submit: () => {},
						cancel: () => {},
					}}
				/>
			)}
			<LinkButton
				className="self-start text-sc-sm"
				data-wizard-omp-without-sign-in
				disabled={preparing !== null}
				onClick={() => void addWithoutSignIn()}
				tone="muted"
			>
				{t("accounts.wizard.ompWithoutSignIn")}
			</LinkButton>
		</div>
	);
}

/** The list and the running sign-in, read from the account's own session (the nearest session runtime). */
function OmpSignIn({
	accountId,
	device,
	pick,
	preparing,
	roster,
	onPick,
	onConnected,
}: {
	accountId: string;
	device?: string;
	pick: { providerId: string; turn: number } | null;
	preparing: string | null;
	roster: ProviderInfo[];
	onPick: (providerId: string) => Promise<boolean>;
	onConnected: () => Promise<void>;
}) {
	const { login, claudePanel, retryLogin } = useProviderConnection(onConnected, undefined, { accountId, device });
	const start = useRef(login.start);
	start.current = login.start;
	const startedTurn = useRef(0);
	const list = useRef<HTMLDivElement>(null);
	useEffect(() => {
		if (!pick || startedTurn.current === pick.turn) return;
		startedTurn.current = pick.turn;
		// The pick was off (disabled) while the account's session answered, and a control that goes off loses focus. The
		// dialog the pick opens gives focus back to what held it, so the pick holds it again first.
		const active = document.activeElement;
		if (active === null || active === document.body || active === list.current?.closest('[role="dialog"]'))
			[...(list.current?.querySelectorAll<HTMLElement>("[data-provider-connect]") ?? [])]
				.find(row => row.getAttribute("data-provider-connect") === pick.providerId)
				?.focus();
		void start.current(pick.providerId);
	}, [pick]);

	const loginProvider = roster.find(provider => provider.id === login.state.providerId);
	const shown = login.state.providerId !== null && (login.state.running || login.state.error !== null);

	return (
		<>
			{claudePanel}
			{shown ? (
				<div data-wizard-omp-login={login.state.providerId}>
					<ProviderLoginPanel
						device={device ?? null}
						login={login}
						onRetry={retryLogin}
						providerName={loginProvider ? shortProviderName(loginProvider) : (login.state.providerId ?? "")}
					/>
				</div>
			) : (
				<div ref={list}>
					<ProviderPicker
						busyProvider={preparing}
						catalog={rosterCatalog(roster)}
						login={{ ...login, busy: login.busy || preparing !== null, start: onPick }}
					/>
				</div>
			)}
		</>
	);
}
