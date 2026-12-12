import { ChevronDown, ChevronRight, FileKey2, FolderOpen, Plus, RefreshCw, Server, Trash2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
	RpcResponse,
	RpcSshHostInfo,
	RpcSshHostInput,
	RpcSshHostsResult,
	RpcSshTestResult,
} from "../../../shared/rpc-types";
import { useTabPollKey } from "../../hooks/use-tab-poll";
import { errorDetail } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { sshDiagnostics } from "../../lib/ssh-diagnostics";
import { useTabRpc } from "../../lib/tab-rpc";
import { useFocusedTabDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import {
	Badge,
	type BadgeVariant,
	Banner,
	Button,
	Card,
	ConfirmDialog,
	CopyButton,
	ErrorDetail,
	IconButton,
	Input,
	ListRow,
	Select,
	SwitchField,
	TextArea,
} from "../common";
import { SettingsRow, SettingsSection } from "./SettingsLayout";
import { SshAgentRow, SshForwardsPanel } from "./SshTools";
import { RpcSkeleton, SettingsErrorBanner, useBusyAction } from "./shared";

interface HostDraft extends RpcSshHostInput {
	name: string;
	scope: "user" | "project";
}

function buildHostInput(draft: HostDraft, includeDescription = false): RpcSshHostInput {
	return {
		host: draft.host.trim(),
		...(draft.username?.trim() ? { username: draft.username.trim() } : {}),
		...(draft.port ? { port: draft.port } : {}),
		...(draft.keyPath?.trim() ? { keyPath: draft.keyPath.trim() } : {}),
		...(includeDescription && draft.description?.trim() ? { description: draft.description.trim() } : {}),
		...(draft.compat ? { compat: true } : {}),
	};
}

const EMPTY_DRAFT: HostDraft = { name: "", host: "", port: 22, scope: "project", compat: false };
type Health = "healthy" | "failed" | "unknown";
const HEALTH_BADGE: Record<Health, BadgeVariant> = { healthy: "success", failed: "error", unknown: "muted" };
const hostHealth = (host: RpcSshHostInfo | undefined, result: RpcSshTestResult | undefined): Health =>
	result?.ok === false ? "failed" : result?.ok === true || host?.os !== undefined ? "healthy" : "unknown";
const toDraft = (host: RpcSshHostInfo): HostDraft => ({
	name: host.name,
	host: host.host,
	username: host.username ?? "",
	port: host.port ?? 22,
	keyPath: host.keyPath ?? "",
	description: host.description ?? "",
	compat: host.compat ?? false,
	scope: host.scope === "user" ? "user" : "project",
});
const targetText = (host: RpcSshHostInfo) =>
	`${host.username ? `${host.username}@` : ""}${host.host}:${host.port ?? 22}`;

export function SshSection() {
	return <SshHosts key={useTabPollKey()} />;
}

function SshHosts() {
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const remote = useFocusedTabDevice() !== undefined;
	const [data, setData] = useState<RpcSshHostsResult>();
	const [selected, setSelected] = useState<RpcSshHostInfo>();
	const selectionRef = useRef<{ name: string; scope: RpcSshHostInfo["scope"] } | undefined>(undefined);
	const [draft, setDraft] = useState<HostDraft>(EMPTY_DRAFT);
	const [creating, setCreating] = useState(false);
	const [loading, setLoading] = useState(true);
	const sshAction = useBusyAction<"save" | "test" | "delete">();
	const [confirmDelete, setConfirmDelete] = useState(false);
	const [error, setError] = useState<string>();
	const [loadError, setLoadError] = useState<string>();
	const [tests, setTests] = useState<Record<string, RpcSshTestResult>>({});
	const [logOpen, setLogOpen] = useState(false);

	const generation = useRef(0);
	const patchDraft = (patch: Partial<HostDraft>) => setDraft(current => ({ ...current, ...patch }));

	const load = useCallback(
		async (preferred?: { name: string; scope: RpcSshHostInfo["scope"] }) => {
			const request = ++generation.current;
			if (!sidecarReady) {
				setData(undefined);
				setError(undefined);
				setLoadError(t("common.notConnected"));
				setLoading(false);
				return;
			}
			setLoading(true);
			try {
				const response = await tabRpc.getSshHosts();
				if (request !== generation.current) return;
				if (!response.success) return setLoadError(response.error);
				const next = response.data as RpcSshHostsResult;
				setData(next);
				const wanted = preferred ?? selectionRef.current;
				const fallback =
					(wanted && next.hosts.find(h => h.name === wanted.name && h.scope === wanted.scope)) ?? next.hosts[0];
				selectionRef.current = fallback ? { name: fallback.name, scope: fallback.scope } : undefined;
				setSelected(fallback);
				if (fallback) setDraft(toDraft(fallback));
				setError(undefined);
				setLoadError(undefined);
			} catch (cause) {
				if (request === generation.current) setLoadError(errorDetail(cause));
			} finally {
				if (request === generation.current) setLoading(false);
			}
		},
		[sidecarReady, t, tabRpc.getSshHosts],
	);

	useEffect(() => {
		void load();
		return () => {
			generation.current++;
		};
	}, [load]);

	const reachable = useMemo(
		() => data?.hosts.filter(host => hostHealth(host, tests[host.name]) === "healthy").length ?? 0,
		[data?.hosts, tests],
	);

	const chooseHost = (host: RpcSshHostInfo) => {
		selectionRef.current = { name: host.name, scope: host.scope };
		setSelected(host);
		setDraft(toDraft(host));
		setCreating(false);
		setError(undefined);
	};

	const addHost = () => {
		selectionRef.current = undefined;
		setCreating(true);
		setSelected(undefined);
		setDraft({ ...EMPTY_DRAFT });
		setError(undefined);
	};

	const chooseKey = async () => {
		const paths = await window.omp.system.showOpenDialog([], { directory: false }).catch(() => null);
		if (paths?.[0]) patchDraft({ keyPath: paths[0] });
	};

	const runSshAction = (
		kind: "save" | "test" | "delete",
		call: () => Promise<RpcResponse>,
		onSuccess: (data: unknown) => Promise<void> | void,
	) =>
		sshAction.run(kind, async () => {
			const request = generation.current;
			if (kind !== "delete") setError(undefined);
			try {
				const response = await call();
				if (request !== generation.current) return;
				if (!response.success) setError(response.error);
				else await onSuccess(response.data);
			} catch (cause) {
				if (request === generation.current) setError(errorDetail(cause));
			}
		});

	const validateDraft = () => {
		if (!draft.name.trim() || !draft.host.trim()) {
			setError(t("ssh.validation.required"));
			return false;
		}
		return true;
	};

	const save = () => {
		if (!sidecarReady || !validateDraft()) return;
		void runSshAction(
			"save",
			() =>
				tabRpc.sshManage({
					action: creating ? "create" : "update",
					scope: draft.scope,
					name: draft.name.trim(),
					...(selected ? { previousName: selected.name } : {}),
					...(selected && selected.scope !== "native" ? { previousScope: selected.scope } : {}),
					host: buildHostInput(draft, true),
				}),
			async () => {
				setCreating(false);
				await load({ name: draft.name.trim(), scope: draft.scope });
			},
		);
	};

	const test = () => {
		if (!sidecarReady || !validateDraft()) return;
		void runSshAction(
			"test",
			() => tabRpc.sshTest({ name: draft.name.trim(), ...buildHostInput(draft) }),
			resultData => {
				const result = resultData as RpcSshTestResult;
				setTests(current => ({ ...current, [result.name]: result }));
				setLogOpen(false);
			},
		);
	};

	const remove = () => {
		setConfirmDelete(false);
		if (!sidecarReady || !selected?.editable) return;
		void runSshAction(
			"delete",
			() =>
				tabRpc.sshManage({
					action: "delete",
					scope: selected.scope === "user" ? "user" : "project",
					name: selected.name,
				}),
			async () => {
				selectionRef.current = undefined;
				setSelected(undefined);
				setCreating(false);
				setDraft({ ...EMPTY_DRAFT });
				await load();
			},
		);
	};

	const busyKind = sshAction.busy;
	const notConnectedTitle = !sidecarReady ? t("common.notConnected") : undefined;
	const detailHealth = hostHealth(selected, tests[draft.name]);
	const testResult = tests[draft.name];
	const hostCount = data?.hosts.length ?? 0;
	const editing = data && (creating || selected !== undefined);
	const ready = sidecarReady && data !== undefined && !loading && !loadError;
	const empty = ready && hostCount === 0;
	const addButton = (
		<Button
			disabled={!ready || busyKind !== null}
			disabledReason={notConnectedTitle}
			icon={<Plus />}
			onClick={addHost}
			size="sm"
		>
			{t("ssh.add")}
		</Button>
	);
	const emptyState = empty && (
		<SettingsRow
			compactControl
			control={creating ? undefined : addButton}
			id="settings-ssh-empty"
			label={<span className="text-(--sc-text-muted)">{t("ssh.empty.title")}</span>}
			tipOnly
		/>
	);
	const statusLead = data && (
		<>
			<Badge dot variant={data.openSshAvailable ? "success" : "error"}>
				{t(data.openSshAvailable ? "ssh.ready.available" : "ssh.ready.missing")}
			</Badge>
			{hostCount > 0 && <Badge>{t("ssh.ready.hosts", { count: hostCount })}</Badge>}
			{hostCount > 0 && <Badge>{t("ssh.ready.reachable", { count: reachable })}</Badge>}
		</>
	);
	const refreshButton = (
		<IconButton
			className="ms-auto"
			disabled={!sidecarReady || loading || busyKind !== null}
			icon={<RefreshCw />}
			label={t("common.refresh")}
			onClick={() => void load()}
			size="sm"
		/>
	);

	return (
		<SettingsSection actions={empty && !creating ? undefined : addButton}>
			{loading && !data && !loadError ? (
				<RpcSkeleton />
			) : (
				<div className="flex flex-col gap-3 py-3" data-ssh-body>
					{remote ? (
						data && (
							<div className="flex flex-wrap items-center gap-2">
								{statusLead}
								{refreshButton}
							</div>
						)
					) : (
						<SshAgentRow lead={statusLead} trail={data ? refreshButton : undefined} />
					)}

					{loadError && (
						<SettingsErrorBanner
							error={loadError}
							live
							onRetry={() => void load()}
							retryDisabled={!sidecarReady}
							retryDisabledReason={notConnectedTitle}
							title={t("ssh.loadFailed")}
						/>
					)}
					{error && (
						<Banner live title={t("ssh.actionFailed")} variant="danger">
							<ErrorDetail error={error} />
						</Banner>
					)}

					{!editing ? (
						emptyState
					) : (
						<Card className="ssh-master-detail overflow-hidden" padding="none">
							<section aria-label={t("ssh.title")} className="ssh-list-pane min-w-0 overflow-y-auto p-1.5">
								{data?.hosts.map(host => {
									const health = hostHealth(host, tests[host.name]);
									return (
										<ListRow
											description={[targetText(host), host.scope, host.os, host.shell]
												.filter(value => value && value !== "unknown")
												.join(" · ")}
											key={`${host.scope}:${host.name}:${host.source}`}
											leading={<Server />}
											meta={
												<Badge dot variant={HEALTH_BADGE[health]}>
													{t(`ssh.health.${health}`)}
												</Badge>
											}
											onClick={() => chooseHost(host)}
											selected={selected?.name === host.name && selected.scope === host.scope}
											title={host.name}
											titleText={host.name}
										/>
									);
								})}
								{emptyState}
							</section>

							<aside className="ssh-detail-pane min-w-0 overflow-y-auto p-4">
								<div className="mb-4 flex items-start gap-2 border-b border-(--sc-line) pb-3">
									<div className="min-w-0 flex-1">
										<h3 className="truncate text-sc-md font-semibold text-(--sc-text)">
											{creating ? t("ssh.newHost") : draft.name || t("ssh.selectHost")}
										</h3>
										{!creating && selected && (
											<p className="mt-0.5 truncate font-mono text-sc-xs text-(--sc-text-muted)">
												{targetText(selected)}
											</p>
										)}
									</div>
									<Badge dot variant={HEALTH_BADGE[detailHealth]}>
										{testResult?.ok === true ? t("ssh.connected") : t(`ssh.health.${detailHealth}`)}
									</Badge>
								</div>

								<div className="flex flex-col gap-3">
									<Input
										label={t("ssh.form.alias")}
										onChange={e => patchDraft({ name: e.target.value })}
										value={draft.name}
									/>
									<Input
										label={t("ssh.form.host")}
										mono
										onChange={e => patchDraft({ host: e.target.value })}
										placeholder="build.example.com"
										value={draft.host}
									/>
									<div className="grid grid-cols-[1fr_6rem] gap-2">
										<Input
											label={t("ssh.form.user")}
											onChange={e => patchDraft({ username: e.target.value })}
											value={draft.username ?? ""}
										/>
										<Input
											label={t("ssh.form.port")}
											max={65535}
											min={1}
											onChange={e => patchDraft({ port: Number(e.target.value) || undefined })}
											type="number"
											value={draft.port ?? ""}
										/>
									</div>
									<Select
										label={t("ssh.form.scope")}
										onChange={e => patchDraft({ scope: e.target.value as "user" | "project" })}
										options={[
											{ value: "project", label: t("ssh.scope.project") },
											{ value: "user", label: t("ssh.scope.user") },
										]}
										value={draft.scope}
									/>
									<Input
										label={t("ssh.form.key")}
										mono
										onChange={e => patchDraft({ keyPath: e.target.value })}
										placeholder="~/.ssh/id_ed25519"
										trailing={
											remote ? undefined : (
												<IconButton
													disabled={!sidecarReady}
													icon={<FolderOpen />}
													label={t("ssh.chooseKey")}
													onClick={() => void chooseKey()}
													size="sm"
												/>
											)
										}
										value={draft.keyPath ?? ""}
									/>
									<TextArea
										label={t("ssh.form.description")}
										onChange={e => patchDraft({ description: e.target.value })}
										rows={2}
										value={draft.description ?? ""}
									/>
									<SwitchField
										checked={draft.compat === true}
										description={t("ssh.form.compatDesc")}
										label={t("ssh.form.compat")}
										onCheckedChange={compat => patchDraft({ compat })}
									/>
								</div>

								<div className="mt-4 flex items-center justify-end gap-2 border-t border-(--sc-line) pt-3">
									{selected?.editable && !creating && (
										<IconButton
											disabled={!sidecarReady || busyKind !== null || loading}
											icon={<Trash2 />}
											label={t("ssh.delete")}
											onClick={() => setConfirmDelete(true)}
											size="sm"
										/>
									)}
									<Button
										disabled={!sidecarReady || (busyKind !== null && busyKind !== "test") || loading}
										icon={<FileKey2 />}
										loading={busyKind === "test"}
										onClick={test}
										size="sm"
									>
										{t("ssh.test")}
									</Button>
									<Button
										disabled={!sidecarReady || (busyKind !== null && busyKind !== "save") || loading}
										loading={busyKind === "save"}
										onClick={save}
										size="sm"
										variant="primary"
									>
										{t("ssh.save")}
									</Button>
								</div>

								{testResult && (
									<Banner
										actions={
											!testResult.ok && (
												<>
													{testResult.log && (
														<Button
															aria-controls="ssh-test-log"
															aria-expanded={logOpen}
															icon={logOpen ? <ChevronDown /> : <ChevronRight />}
															onClick={() => setLogOpen(open => !open)}
															size="sm"
														>
															{t("ssh.test.log")}
														</Button>
													)}
													<CopyButton
														label={t("ssh.test.copyDiagnostics")}
														text={() =>
															sshDiagnostics(testResult, {
																name: draft.name.trim(),
																host: draft.host.trim(),
																...(draft.username?.trim() ? { username: draft.username.trim() } : {}),
															})
														}
													/>
												</>
											)
										}
										className="mt-3"
										live
										title={t(testResult.ok ? "ssh.test.success" : "ssh.test.failed")}
										variant={testResult.ok ? "success" : "danger"}
									>
										{testResult.ok
											? [testResult.os, testResult.shell, testResult.transferShell]
													.filter(Boolean)
													.join(" · ")
											: testResult.error}
									</Banner>
								)}
								{testResult && !testResult.ok && testResult.log && logOpen && (
									<Card
										aria-label={t("ssh.test.log")}
										as="pre"
										className="mt-2 max-h-64 min-w-0 overflow-auto px-2 py-1.5 font-mono text-sc-xs break-all whitespace-pre-wrap text-(--sc-text-secondary) select-text"
										id="ssh-test-log"
										padding="none"
										surface="code"
										tabIndex={0}
									>
										{testResult.log}
									</Card>
								)}
								{!creating && selected && !remote && (
									<SshForwardsPanel
										target={{
											name: selected.name,
											host: selected.host,
											...(selected.username ? { username: selected.username } : {}),
											...(selected.port ? { port: selected.port } : {}),
											...(selected.keyPath ? { keyPath: selected.keyPath } : {}),
										}}
									/>
								)}
							</aside>
						</Card>
					)}
				</div>
			)}

			<ConfirmDialog
				busy={busyKind === "delete"}
				consequence={t("ssh.deleteWarning")}
				onCancel={() => setConfirmDelete(false)}
				onConfirm={remove}
				open={confirmDelete}
				title={t("ssh.deleteTitle", { name: selected?.name ?? "" })}
			>
				{t("ssh.deleteBody", { name: selected?.name ?? "", target: selected ? targetText(selected) : "" })}
			</ConfirmDialog>
		</SettingsSection>
	);
}
