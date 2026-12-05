/**
 * 2-step Account Creation Wizard (`+ 계정 추가`).
 *
 * Passively probes the host ONLY when opened (`accounts:probe-host`), NEVER
 * auto-registering any account. Supports:
 * - Provider CLI (Claude Code, Codex CLI, Antigravity CLI): fresh isolated login
 *   primary action + explicit secondary opt-in to import existing host login.
 * - Direct LLM API (Anthropic, OpenAI, Google Gemini, OpenRouter, OpenAI-Compatible):
 *   encrypted API key + optional/required base URL.
 * - OMP runtime: isolated profile or existing host OMP config.
 */

import { ArrowLeft, Cpu, Download, ExternalLink, KeyRound, ShieldCheck, Terminal } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { type AccountRuntimeKind, ipcBackendDisplayName, ipcBackendsEqual } from "../../../../shared/account-channels";
import {
	type AccountsProbeHostResponse,
	accountDisplayIdentity,
	type RegisteredAccount,
} from "../../../../shared/accounts";
import type { BackendId } from "../../../../shared/agent-backends";
import { cliToolForBackend } from "../../../../shared/cli-tools";
import { copyText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useAccountsStore as localAccountsStore } from "../../../stores/accounts";
import { toast } from "../../../stores/toast";
import { BackendMark } from "../../agent-backends/BackendMark";
import { Badge, Banner, Button, Card, Input, ListRow, Modal, Spinner } from "../../common";
import { CliInstallInline } from "./CliToolsBlock";

interface PendingCliLoginState {
	loginId: string;
	authUrl: string | null;
	deviceCode?: string | null;
	label: string;
	/** Account id already created in `needs_auth` state by Rust Core `add-cli-start`, when present. */
	pendingAccountId: string | null;
}

export interface AddAccountModalProps {
	accountsStore?: typeof localAccountsStore;
	deviceName?: string;
	renew?: RegisteredAccount | null;
	open: boolean;
	onClose: () => void;
	onAdded?: (accountId: string) => void;
}

const CLI_BACKENDS: readonly BackendId[] = [
	{ kind: "provider_cli", provider: "claude_code" },
	{ kind: "provider_cli", provider: "codex" },
	{ kind: "provider_cli", provider: "antigravity" },
];

const API_BACKENDS: readonly BackendId[] = [
	{ kind: "direct_api", provider: "anthropic" },
	{ kind: "direct_api", provider: "open_ai" },
	{ kind: "direct_api", provider: "google" },
	{ kind: "direct_api", provider: "open_router" },
	{ kind: "direct_api", provider: "open_ai_compatible" },
];

export function AddAccountModal({
	open,
	onClose,
	onAdded,
	accountsStore: useAccountsStore = localAccountsStore,
	deviceName,
	renew,
}: AddAccountModalProps) {
	const t = useT();
	const accounts = useAccountsStore(state => state.accounts);
	const loadAccounts = useAccountsStore(state => state.load);
	const probeHost = useAccountsStore(state => state.probeHost);
	const addCliStart = useAccountsStore(state => state.addCliStart);
	const addCliCancel = useAccountsStore(state => state.addCliCancel);
	const cliLoginStatus = useAccountsStore(state => state.cliLoginStatus);
	const updateAccount = useAccountsStore(state => state.updateAccount);
	const addApi = useAccountsStore(state => state.addApi);
	const addOmp = useAccountsStore(state => state.addOmp);

	const codeInput = useRef<HTMLInputElement>(null);
	const [answered, setAnswered] = useState(false);
	const [step, setStep] = useState<"category" | "configure" | "pending">("category");
	const [category, setCategory] = useState<AccountRuntimeKind>("provider_cli");
	const [selectedBackend, setSelectedBackend] = useState<BackendId>(CLI_BACKENDS[0]);
	const [apiKey, setApiKey] = useState("");
	const [customBaseUrl, setCustomBaseUrl] = useState("");
	const [ompMode, setOmpMode] = useState<"isolated" | "existing_host">("isolated");
	const [probe, setProbe] = useState<AccountsProbeHostResponse | null>(null);
	const [pendingLogin, setPendingLogin] = useState<PendingCliLoginState | null>(null);
	const [cancellingLogin, setCancellingLogin] = useState(false);
	const [submitting, setSubmitting] = useState(false);
	const [error, setError] = useState<string | null>(null);

	const activeFlow = useRef<{ loginId?: string } | null>(null);
	useEffect(() => {
		if (!open) return;
		const flow: { loginId?: string } = {};
		activeFlow.current = flow;
		return () => {
			activeFlow.current = null;
			if (flow.loginId) void addCliCancel(flow.loginId).catch(() => {});
		};
	}, [open, addCliCancel]);

	useEffect(() => {
		if (!open) return;
		setAnswered(false);
		setStep(renew ? "configure" : "category");
		if (renew) {
			setCategory(renew.kind);
			setSelectedBackend(renew.backend);
		}
		setError(null);
		setApiKey("");
		setCustomBaseUrl(renew?.customBaseUrl ?? "");
		setOmpMode("isolated");
		if (activeFlow.current) activeFlow.current.loginId = undefined;
		setPendingLogin(null);
		setCancellingLogin(false);
		let cancelled = false;
		void probeHost()
			.then(result => {
				if (!cancelled && result) setProbe(result);
			})
			.catch(() => undefined);
		return () => {
			cancelled = true;
		};
	}, [open, probeHost, renew]);

	// While an interactive CLI sign-in is pending, watch its target store and poll the initiator-only
	// `accounts:cli-login-status` channel for late OAuth URLs (>1.2s) and terminal error/completion.
	useEffect(() => {
		if (!open || !pendingLogin) return;
		const matched = accounts.find(account => account.id === pendingLogin.pendingAccountId);
		const finish = (id: string) => {
			if (activeFlow.current?.loginId !== pendingLogin.loginId) return;
			activeFlow.current.loginId = undefined;
			setPendingLogin(null);
			if (!renew) {
				const latest = useAccountsStore.getState().accounts;
				const added = latest.find(account => account.id === id);
				toast({
					variant: "success",
					message: t("accounts.wizard.added", {
						label: added ? accountDisplayIdentity(added, latest, t) : pendingLogin.label,
					}),
				});
			}
			onAdded?.(id);
			onClose();
		};
		if (!renew && matched?.status.state === "ready") {
			finish(matched.id);
			return;
		}
		if (!renew && matched?.status.state === "error") {
			if (activeFlow.current) activeFlow.current.loginId = undefined;
			setPendingLogin(null);
			setError(matched.status.message || t("accounts.wizard.addFailed"));
			setStep("configure");
			return;
		}
		let cancelled = false;
		const pollStatus = async () => {
			// R5 P2-13: Never race a background status poll against an in-flight cancel request.
			if (cancellingLogin) return;
			try {
				const st = await cliLoginStatus(pendingLogin.loginId);
				if (cancelled || cancellingLogin || !st) return;
				if (
					(st.authUrl && st.authUrl !== pendingLogin.authUrl) ||
					(st.deviceCode && st.deviceCode !== pendingLogin.deviceCode)
				) {
					setPendingLogin(prev =>
						prev
							? { ...prev, authUrl: st.authUrl ?? prev.authUrl, deviceCode: st.deviceCode ?? prev.deviceCode }
							: prev,
					);
				}
				if (st.status === "error" || st.status === "not_found") {
					if (activeFlow.current) activeFlow.current.loginId = undefined;
					setPendingLogin(null);
					setError(
						st.status === "not_found"
							? t("accounts.wizard.addFailed")
							: st.error || t("accounts.wizard.addFailed"),
					);
					setStep("configure");
					return;
				}
				if (st.status === "completed") {
					void loadAccounts(true);
					const id = renew?.id ?? st.accountId ?? pendingLogin.pendingAccountId;
					if (id) finish(id);
					return;
				}
			} catch {
				// Best-effort status poll; accounts list refresh still runs.
			}
			if (!cancelled) void loadAccounts(true);
		};
		const timer = setInterval(() => {
			void pollStatus();
		}, 1200);
		return () => {
			cancelled = true;
			clearInterval(timer);
		};
	}, [
		accounts,
		cancellingLogin,
		cliLoginStatus,
		loadAccounts,
		onAdded,
		onClose,
		open,
		pendingLogin,
		renew,
		t,
		useAccountsStore,
	]);

	const cancelPendingLogin = useCallback(
		async (closeAfter: boolean) => {
			if (!pendingLogin) {
				if (closeAfter) onClose();
				return;
			}
			const loginId = pendingLogin.loginId;
			setCancellingLogin(true);
			setError(null);
			try {
				const res = await addCliCancel(loginId);
				if (!res.ok) {
					// If the backend login session is already gone (e.g. after core restart), clear the
					// stale `loginId` cleanly so the modal can always exit/close instead of trapping the user.
					if (/not\s*found/i.test(res.error ?? "")) {
						if (activeFlow.current) activeFlow.current.loginId = undefined;
						setPendingLogin(null);
						if (closeAfter) {
							onClose();
						} else {
							setError(res.error || t("accounts.wizard.addFailed"));
							setStep("configure");
						}
						return;
					}
					// Otherwise keep `pendingLogin` (`loginId`) intact so the user can retry cancellation!
					setError(res.error || t("accounts.wizard.addFailed"));
					return;
				}
				if (activeFlow.current) activeFlow.current.loginId = undefined;
				setPendingLogin(null);
				if (closeAfter) {
					onClose();
				} else {
					setStep("configure");
					toast({ variant: "info", message: t("accounts.wizard.loginCancelled") });
				}
			} catch (cause) {
				// Item 16: Keep `pendingLogin` (`loginId`) intact on error so user can retry!
				setError(cause instanceof Error ? cause.message : String(cause));
			} finally {
				setCancellingLogin(false);
			}
		},
		[addCliCancel, onClose, pendingLogin, t],
	);

	const handleClose = useCallback(() => {
		if (pendingLogin) {
			void cancelPendingLogin(true);
			return;
		}
		onClose();
	}, [cancelPendingLogin, onClose, pendingLogin]);

	const chooseCategory = (next: AccountRuntimeKind) => {
		setCategory(next);
		setError(null);
		if (next === "provider_cli") {
			setSelectedBackend(CLI_BACKENDS[0]);
		} else if (next === "direct_api") {
			setSelectedBackend(API_BACKENDS[0]);
		} else {
			setSelectedBackend({ kind: "omp" });
		}
		setStep("configure");
	};

	const inlineCli = cliToolForBackend(renew?.backend ?? selectedBackend);
	const activeCliProbe = probe?.clis.find(item => ipcBackendsEqual(item.backend, selectedBackend));
	const needsBaseUrl = selectedBackend.kind === "direct_api" && selectedBackend.provider === "open_ai_compatible";

	const submitCli = async (mode: "fresh_login" | "import_host") => {
		setSubmitting(true);
		setAnswered(false);
		setError(null);
		const resolvedLabel = ipcBackendDisplayName(selectedBackend);
		try {
			const flow = activeFlow.current;
			const res = await addCliStart(
				renew
					? { mode: "reauthenticate", id: renew.id }
					: {
							backend: selectedBackend,
							label: resolvedLabel,
							mode,
						},
			);
			if (!flow || activeFlow.current !== flow) {
				if (res.status === "pending" && res.loginId) await addCliCancel(res.loginId);
				return;
			}
			if (res.status === "pending") {
				flow.loginId = res.loginId ?? undefined;
				setPendingLogin({
					loginId: res.loginId ?? "",
					authUrl: res.authUrl ?? null,
					label: resolvedLabel,
					pendingAccountId: res.account?.id ?? null,
				});
				setStep("pending");
				return;
			}
			if (res.status === "error" || !res.account) {
				setError(res.error ?? t("accounts.wizard.addFailed"));
				return;
			}
			if (res.account.status.state !== "ready") {
				if (res.account.status.state === "needs_auth" && res.loginId) {
					flow.loginId = res.loginId;
					setPendingLogin({
						loginId: res.loginId,
						authUrl: res.authUrl ?? null,
						label: accountDisplayIdentity(res.account, accounts, t),
						pendingAccountId: res.account.id,
					});
					setStep("pending");
					return;
				}
				setError(
					res.account.status.state === "error"
						? res.account.status.message
						: (res.error ?? t("accounts.wizard.addFailed")),
				);
				return;
			}
			toast({
				variant: "success",
				message: t("accounts.wizard.added", { label: accountDisplayIdentity(res.account, accounts, t) }),
			});
			onAdded?.(res.account.id);
			onClose();
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : String(cause));
		} finally {
			setSubmitting(false);
		}
	};

	const submitApi = async () => {
		if (!apiKey.trim()) {
			setError(t("accounts.wizard.apiKeyRequired"));
			return;
		}
		if (needsBaseUrl && !customBaseUrl.trim()) {
			setError(t("accounts.wizard.baseUrlRequired"));
			return;
		}
		setSubmitting(true);
		setError(null);
		try {
			const res = renew
				? await updateAccount({ id: renew.id, apiKey: apiKey.trim() })
				: await addApi({
						backend: selectedBackend,
						label: ipcBackendDisplayName(selectedBackend),
						apiKey: apiKey.trim(),
						customBaseUrl: customBaseUrl.trim() || null,
					});
			if (!res.ok || !res.account) {
				setError(res.error ?? t("accounts.wizard.addFailed"));
				return;
			}
			toast({
				variant: "success",
				message: t("accounts.wizard.added", { label: accountDisplayIdentity(res.account, accounts, t) }),
			});
			onAdded?.(res.account.id);
			onClose();
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : String(cause));
		} finally {
			setSubmitting(false);
		}
	};

	const submitOmp = async () => {
		setSubmitting(true);
		setError(null);
		try {
			const res = await addOmp({
				label: "OMP",
				mode: ompMode,
			});
			if (!res.ok || !res.account) {
				setError(res.error ?? t("accounts.wizard.addFailed"));
				return;
			}
			toast({
				variant: "success",
				message: t("accounts.wizard.added", { label: accountDisplayIdentity(res.account, accounts, t) }),
			});
			onAdded?.(res.account.id);
			onClose();
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : String(cause));
		} finally {
			setSubmitting(false);
		}
	};

	return (
		<Modal
			footer={
				step === "pending" ? (
					<Button
						data-wizard-cancel-pending
						loading={cancellingLogin}
						onClick={() => void cancelPendingLogin(false)}
						variant="secondary"
					>
						{t("accounts.wizard.cancelLogin")}
					</Button>
				) : step === "configure" ? (
					<>
						<Button
							disabled={submitting || !!renew}
							icon={<ArrowLeft />}
							onClick={() => {
								setStep("category");
								setError(null);
							}}
							variant="ghost"
						>
							{t("common.back")}
						</Button>
						<span className="flex-1" />
						<Button disabled={submitting} onClick={handleClose} variant="ghost">
							{t("common.cancel")}
						</Button>
						{category === "provider_cli" ? (
							<Button
								data-wizard-submit-cli-fresh
								loading={submitting}
								onClick={() => void submitCli("fresh_login")}
								variant="primary"
							>
								{t(renew ? "accounts.reauthenticate" : "accounts.wizard.cliFreshLogin")}
							</Button>
						) : category === "direct_api" ? (
							<Button
								data-wizard-submit-api
								disabled={!apiKey.trim() || (needsBaseUrl && !customBaseUrl.trim())}
								loading={submitting}
								onClick={() => void submitApi()}
								variant="primary"
							>
								{t("accounts.wizard.saveApiAccount")}
							</Button>
						) : (
							<Button
								data-wizard-submit-omp
								loading={submitting}
								onClick={() => void submitOmp()}
								variant="primary"
							>
								{t("accounts.wizard.addOmpAction")}
							</Button>
						)}
					</>
				) : (
					<Button onClick={handleClose} variant="ghost">
						{t("common.cancel")}
					</Button>
				)
			}
			onClose={handleClose}
			open={open}
			size="md"
			title={
				renew
					? [t("accounts.reauthenticate"), accountDisplayIdentity(renew, accounts, t), deviceName]
							.filter(Boolean)
							.join(" · ")
					: deviceName
						? t("accounts.remote.add", { name: deviceName })
						: t("accounts.wizard.title")
			}
		>
			{step === "pending" && pendingLogin ? (
				<div
					className="flex flex-col gap-3.5"
					data-add-account-step="pending"
					data-pending-login-id={pendingLogin.loginId}
				>
					<Card className="flex flex-col items-center gap-3 text-center" padding="lg" radius="lg">
						<Spinner size="md" />
						<div className="flex flex-col gap-1">
							<p className="text-sc-sm font-medium text-(--sc-text)">{t("accounts.wizard.pendingTitle")}</p>
							<p className="text-sc-md text-(--sc-text-secondary)">
								{t("accounts.wizard.pendingDesc", { label: pendingLogin.label })}
							</p>
						</div>
						{pendingLogin.authUrl && (
							<div className="flex w-full flex-col items-center gap-2 pt-1">
								<Button
									data-wizard-open-auth-url
									icon={<ExternalLink />}
									onClick={() => {
										if (pendingLogin.authUrl) {
											void window.omp?.system?.openExternal?.(pendingLogin.authUrl)?.catch(() => undefined);
										}
									}}
									size="sm"
									variant="primary"
								>
									{t("accounts.wizard.openAuthUrl")}
								</Button>
								<code
									className="max-w-full truncate rounded-(--sc-radius-md) bg-(--sc-surface-popover) px-2 py-1 font-mono text-sc-xs text-(--sc-text-muted)"
									data-wizard-auth-url-text
								>
									{pendingLogin.authUrl}
								</code>
							</div>
						)}
						{pendingLogin.deviceCode && (
							<div className="flex items-center gap-2">
								<code data-device-code>{pendingLogin.deviceCode}</code>
								<Button
									size="sm"
									onClick={async () => {
										if (pendingLogin.deviceCode && !(await copyText(pendingLogin.deviceCode)))
											setError(t("accounts.remote.copyFailed"));
									}}
								>
									{t("common.copy")}
								</Button>
							</div>
						)}
						{selectedBackend.kind === "provider_cli" &&
							selectedBackend.provider !== "codex" &&
							pendingLogin.authUrl &&
							!answered && (
								<form
									className="flex w-full gap-2"
									onSubmit={async event => {
										event.preventDefault();
										const code = codeInput.current?.value.trim();
										if (!code || submitting) return;
										setSubmitting(true);
										setError(null);
										try {
											const result = await addCliStart({
												mode: "submit_code",
												loginId: pendingLogin.loginId,
												code,
											});
											if (result.status === "error")
												setError(result.error ?? t("accounts.wizard.addFailed"));
											else setAnswered(true);
										} catch {
											setError(t("accounts.wizard.addFailed"));
										} finally {
											setSubmitting(false);
										}
									}}
								>
									<Input
										ref={codeInput}
										type="password"
										required
										autoComplete="off"
										aria-label={t("extDialog.oauthPaste.field")}
										placeholder={t("extDialog.oauthPaste.field")}
									/>
									<Button type="submit" disabled={submitting} data-wizard-send-code>
										{t("providerList.login.submit")}
									</Button>
								</form>
							)}
					</Card>
					{error && (
						<Banner live variant="danger">
							{error}
						</Banner>
					)}
				</div>
			) : step === "category" ? (
				<div className="flex flex-col gap-2" data-add-account-step="category">
					<p className="text-sc-sm text-(--sc-text-secondary)">{t("accounts.wizard.chooseType")}</p>
					<Card className="divide-y divide-(--sc-line)" padding="none" radius="lg">
						<ListRow
							buttonProps={{ "data-wizard-category": "provider_cli" }}
							leading={<Terminal aria-hidden className="text-(--sc-accent)" />}
							onClick={() => chooseCategory("provider_cli")}
							title={t("accounts.kind.providerCli")}
						/>
						<ListRow
							buttonProps={{ "data-wizard-category": "direct_api" }}
							leading={<KeyRound aria-hidden className="text-(--sc-accent)" />}
							onClick={() => chooseCategory("direct_api")}
							title={t("accounts.kind.directApi")}
						/>
						<ListRow
							buttonProps={{ "data-wizard-category": "omp" }}
							leading={<Cpu aria-hidden className="text-(--sc-accent)" />}
							meta={
								probe?.ompInstalled ? (
									<Badge variant="success">{t("accounts.wizard.installed")}</Badge>
								) : undefined
							}
							onClick={() => chooseCategory("omp")}
							title={t("accounts.kind.omp")}
						/>
					</Card>
				</div>
			) : (
				<div className="flex flex-col gap-3.5" data-add-account-step="configure">
					{error && (
						<Banner live variant="danger">
							{error}
						</Banner>
					)}
					{/* A missing CLI installs before its sign-in starts (on the host for a paired computer's page). */}
					{submitting && !deviceName && inlineCli && <CliInstallInline cli={inlineCli} />}

					{category === "provider_cli" && !renew && (
						<>
							<div className="flex flex-col gap-1.5">
								<span className="text-sc-md font-medium text-(--sc-text-secondary)">
									{t("accounts.wizard.selectCli")}
								</span>
								<Card className="divide-y divide-(--sc-line)" padding="none" radius="md">
									{CLI_BACKENDS.map(backend => {
										const itemProbe = probe?.clis.find(item => ipcBackendsEqual(item.backend, backend));
										const selected = ipcBackendsEqual(selectedBackend, backend);
										const name = ipcBackendDisplayName(backend);
										return (
											<ListRow
												buttonProps={{
													"data-wizard-backend":
														backend.kind === "provider_cli" ? backend.provider : backend.kind,
												}}
												key={name}
												leading={<BackendMark backend={backend} className="size-4" />}
												meta={
													itemProbe ? (
														<Badge variant={itemProbe.installed ? "success" : "default"}>
															{itemProbe.installed
																? t("accounts.wizard.installed")
																: t("accounts.wizard.notInstalled")}
														</Badge>
													) : undefined
												}
												onClick={() => setSelectedBackend(backend)}
												selected={selected}
												size="sm"
												title={name}
											/>
										);
									})}
								</Card>
							</div>

							<Card className="flex flex-col gap-2" padding="sm" radius="md">
								<div className="flex items-center gap-1.5 text-sc-md font-medium text-(--sc-text)">
									<ShieldCheck className="size-(--sc-icon-sm) text-(--sc-accent)" />
									<span>{t("accounts.wizard.isolatedNoteTitle")}</span>
								</div>
								<p className="text-sc-md text-(--sc-text-muted)">{t("accounts.wizard.isolatedNoteDesc")}</p>
								{activeCliProbe?.installed &&
									!activeCliProbe.hasExistingHostLogin &&
									selectedBackend.kind === "provider_cli" &&
									selectedBackend.provider !== "codex" && (
										<p className="text-sc-md text-(--sc-text-muted)">{t("accounts.wizard.systemLogin")}</p>
									)}
								{activeCliProbe?.hasExistingHostLogin && (
									<div className="mt-1 flex items-center justify-between gap-2 border-t border-(--sc-line) pt-2">
										<span className="text-sc-sm text-(--sc-text-secondary)">
											{t("accounts.wizard.existingHostDetected")}
										</span>
										<Button
											data-wizard-submit-cli-import
											disabled={submitting}
											icon={<Download />}
											onClick={() => void submitCli("import_host")}
											size="sm"
											variant="secondary"
										>
											{t("accounts.wizard.cliImportHost")}
										</Button>
									</div>
								)}
							</Card>
						</>
					)}

					{category === "direct_api" && (
						<>
							{!renew && (
								<div className="flex flex-col gap-1.5">
									<span className="text-sc-md font-medium text-(--sc-text-secondary)">
										{t("accounts.wizard.selectProvider")}
									</span>
									<Card className="divide-y divide-(--sc-line)" padding="none" radius="md">
										{API_BACKENDS.map(backend => {
											const selected = ipcBackendsEqual(selectedBackend, backend);
											const name = ipcBackendDisplayName(backend);
											return (
												<ListRow
													buttonProps={{
														"data-wizard-backend":
															backend.kind === "direct_api" ? backend.provider : backend.kind,
													}}
													key={name}
													leading={<BackendMark backend={backend} className="size-4" />}
													onClick={() => setSelectedBackend(backend)}
													selected={selected}
													size="sm"
													title={name}
												/>
											);
										})}
									</Card>
								</div>
							)}
							<div className="flex flex-col gap-1.5">
								<label className="text-sc-md font-medium text-(--sc-text-secondary)" htmlFor="wizard-api-key">
									{t("accounts.field.apiKey")}
								</label>
								<Input
									autoComplete="off"
									id="wizard-api-key"
									onChange={event => setApiKey(event.target.value)}
									placeholder={t("accounts.wizard.apiKeyPlaceholder")}
									type="password"
									value={apiKey}
								/>
							</div>

							{!renew && (
								<div className="flex flex-col gap-1.5">
									<label
										className="text-sc-md font-medium text-(--sc-text-secondary)"
										htmlFor="wizard-api-url"
									>
										{needsBaseUrl ? t("accounts.field.baseUrlRequired") : t("accounts.field.baseUrlOptional")}
									</label>
									<Input
										id="wizard-api-url"
										onChange={event => setCustomBaseUrl(event.target.value)}
										placeholder="https://api.example.com/v1"
										value={customBaseUrl}
									/>
								</div>
							)}
						</>
					)}

					{category === "omp" && (
						<div className="flex flex-col gap-1.5">
							<h3 className="text-sc-md font-medium text-(--sc-text-secondary)">
								{t("accounts.wizard.selectOmpProfile")}
							</h3>
							<Card className="divide-y divide-(--sc-line)" padding="none" radius="md">
								<ListRow
									onClick={() => setOmpMode("isolated")}
									selected={ompMode === "isolated"}
									size="sm"
									title={t("accounts.wizard.ompIsolatedTitle")}
								/>
								<ListRow
									onClick={() => setOmpMode("existing_host")}
									selected={ompMode === "existing_host"}
									size="sm"
									title={t("accounts.wizard.ompExistingTitle")}
								/>
							</Card>
						</div>
					)}
				</div>
			)}
		</Modal>
	);
}
