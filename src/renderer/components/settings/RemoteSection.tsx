import { Ban, Gauge, Monitor, MoreHorizontal, Pencil, Trash2 } from "lucide-react";
import { useEffect, useId, useState } from "react";
import type { RemoteState, TailnetComputer } from "../../../shared/ipc-types";
import { compareVersions } from "../../../shared/version";
import { useHostAppearanceStore } from "../../hooks/use-host-appearance";
import { useT } from "../../lib/i18n";
import { useTimeAgos } from "../../lib/now-tick";
import { loadMobileWeb, useMobileWebStore } from "../../stores/mobile-web";
import { loadRemoteState, useRemoteStore } from "../../stores/remote";
import { toastError } from "../../stores/toast";
import { Badge, Banner, Button, ConfirmDialog, CopyButton, IconButton, Input, ListRow, MenuButton } from "../common";
import { LINK_BADGE } from "../remote/DeviceChip";
import {
	ConfirmNewDevicesRow,
	DeviceNameField,
	MobileWebAllowedUsers,
	MobileWebBlocked,
	PeerLimitsDialog,
	peerUsageLine,
} from "./MobileWebDevices";
import { SettingsRow, SettingsSection, SettingsSwitchRow } from "./SettingsLayout";
import { SettingsLoadGate, type Translate, useAsyncAction, useBusyAction, useConfirm, useDraftText } from "./shared";

async function mutate(action: () => Promise<RemoteState>, failureTitle: string): Promise<void> {
	try {
		useRemoteStore.getState().apply(await action());
	} catch (error) {
		toastError({ title: failureTitle, error });
	}
}

function TailscaleRow({ phase }: { phase: RemoteState["tailnet"] }) {
	const t = useT();
	const tsAction = useAsyncAction();
	if (phase === "ready") return null;
	const action = phase === "not-installed" ? "install" : "start-app";
	return (
		<SettingsRow
			control={
				<Button
					data-remote-tailscale-action={action}
					loading={tsAction.busy}
					onClick={() =>
						void tsAction.run(() =>
							mutate(() => window.omp.remote.tailscaleAction(action), t("remote.tailscale.failed")),
						)
					}
					size="sm"
					variant="secondary"
				>
					{t(action === "install" ? "remote.tailscale.install" : "remote.tailscale.open")}
				</Button>
			}
			id="settings-remote-tailscale"
			label={<span data-remote-tailscale={phase}>{t(`remote.tailscale.${phase}`)}</span>}
		/>
	);
}

function TailnetComputers({ ready }: { ready: boolean }) {
	const t = useT();
	const [computers, setComputers] = useState<TailnetComputer[] | null>(null);
	const connectAction = useBusyAction<string>();
	useEffect(() => {
		const off = window.omp.remote.onTailnet(setComputers);
		window.omp.remote.watchTailnet(true).then(
			list => setComputers(Array.isArray(list) ? list : []),
			() => setComputers([]),
		);
		return () => {
			off();
			void window.omp.remote.watchTailnet(false).catch(() => {});
		};
	}, []);
	if (!ready) return null;
	if (computers === null || computers.length === 0) {
		return (
			<SettingsRow
				compactControl
				control={
					<span
						className="text-sc-sm text-(--sc-text-muted)"
						data-remote-tailnet-empty={computers === null ? undefined : ""}
					>
						{t(computers === null ? "remote.tailnet.searching" : "remote.tailnet.empty")}
					</span>
				}
				label={t("remote.tailnet.title")}
				tipOnly
			/>
		);
	}
	return (
		<SettingsRow label={t("remote.tailnet.title")} tipOnly>
			<div className="flex flex-col gap-px" data-remote-tailnet>
				{computers.map(computer => {
					const status =
						computer.state === "refused"
							? t(`remote.tailnet.refused.${computer.refusal ?? "protocol"}`)
							: t(computer.state === "available" ? "remote.tailnet.available" : "remote.tailnet.absent");
					return (
						<ListRow
							key={computer.nodeId}
							leading={<Monitor aria-hidden />}
							rowProps={{
								"data-remote-tailnet-row": computer.nodeId,
								"data-remote-tailnet-state": computer.state,
							}}
							secondary={
								<span title={computer.login ?? undefined}>
									{computer.login ? `${computer.login} · ${status}` : status}
								</span>
							}
							title={computer.name}
							titleText={computer.name}
							trailing={
								computer.connected ? (
									<Badge variant="muted">{t("remote.tailnet.connected")}</Badge>
								) : computer.state === "available" ? (
									<Button
										aria-label={t("remote.tailnet.connectLabel", { name: computer.name })}
										data-remote-tailnet-connect={computer.nodeId}
										loading={connectAction.busy === computer.nodeId}
										onClick={() =>
											void connectAction.run(
												computer.nodeId,
												async () => {
													await window.omp.remote.connect(computer.nodeId);
													await loadRemoteState();
												},
												t("remote.tailnet.connectFailed"),
											)
										}
										size="sm"
										variant="secondary"
									>
										{t("remote.tailnet.connect")}
									</Button>
								) : undefined
							}
						/>
					);
				})}
			</div>
		</SettingsRow>
	);
}

function DeviceNameRow({ name }: { name: string }) {
	const t = useT();
	const inputId = useId();
	const field = useDraftText(name, value => {
		const next = value.trim();
		if (!next || next === name) return field.setDraft(name);
		void mutate(() => window.omp.remote.setDeviceName(next), t("remote.host.renameFailed"));
	});
	return (
		<SettingsRow
			control={
				<Input
					controlSize="sm"
					id={inputId}
					maxLength={64}
					onBlur={field.onBlur}
					onChange={e => field.setDraft(e.target.value)}
					onFocus={field.onFocus}
					onKeyDown={field.onKeyDown}
					value={field.draft}
				/>
			}
			htmlFor={inputId}
			label={t("remote.host.name")}
		/>
	);
}

function RenameButton({ name, offline, onClick }: { name: string; offline: boolean; onClick: () => void }) {
	const t = useT();
	return (
		<IconButton
			data-device-rename-button
			disabled={offline}
			icon={<Pencil />}
			label={t(offline ? "remote.renameOffline" : "remote.rename", { name })}
			onClick={onClick}
			size="sm"
		/>
	);
}

function versionLabel(theirs: string, ours: string | undefined, t: Translate): string {
	const order = ours ? compareVersions(theirs, ours) : null;
	return t(
		order !== null && order < 0
			? "remote.versionOlder"
			: order !== null && order > 0
				? "remote.versionNewer"
				: "remote.version",
		{
			version: theirs,
		},
	);
}

export function RemoteSection() {
	const t = useT();
	const state = useRemoteStore(store => store.state);
	const loadError = useRemoteStore(store => store.loadError);
	const hostAppearance = useHostAppearanceStore(store => store.enabled);
	const setHostAppearance = useHostAppearanceStore(store => store.setEnabled);
	const toggleAction = useAsyncAction();
	const removeConfirm = useConfirm<{ kind: "peer" | "host" | "block"; deviceId: string; name: string }>();
	const [limitsFor, setLimitsFor] = useState<string | null>(null);
	const [renaming, setRenaming] = useState<string | null>(null);
	const mobileWeb = useMobileWebStore(store => store.state);
	const blocked = useMobileWebStore(store => store.blocked);
	const peerSeen = useTimeAgos(state?.host.peers.map(peer => (peer.online ? null : peer.lastSeenAt)) ?? []);

	const confirmRemove = () =>
		removeConfirm.confirm(target => {
			const action = {
				peer: () => window.omp.remote.revokePeer(target.deviceId),
				host: () => window.omp.remote.removeHost(target.deviceId),
				block: () => window.omp.remote.blockPeer(target.deviceId),
			}[target.kind];
			void mutate(action, t(target.kind === "block" ? "remote.blockFailed" : "remote.removeFailed")).then(() => {
				if (target.kind === "block") void loadMobileWeb();
			});
		});

	useEffect(() => {
		void loadRemoteState();
		void loadMobileWeb();
	}, []);

	if (!state) {
		return (
			<SettingsLoadGate
				error={loadError}
				errorTitle={t("remote.loadFailed")}
				onRetry={() => void loadRemoteState()}
				ready={false}
			>
				{null}
			</SettingsLoadGate>
		);
	}

	const { host, hosts } = state;
	const renameableTitle = (key: string, name: string, onSave: (next: string) => void) =>
		renaming === key ? <DeviceNameField name={name} onDone={() => setRenaming(null)} onSave={onSave} /> : name;

	return (
		<div data-remote-section>
			{state.forgotten.length > 0 && (
				<Banner
					actions={
						<Button
							data-remote-forgotten-dismiss
							onClick={() => void mutate(() => window.omp.remote.dismissForgotten(), t("remote.loadFailed"))}
							size="sm"
							variant="secondary"
						>
							{t("remote.forgotten.dismiss")}
						</Button>
					}
					title={t("remote.forgotten.title")}
					variant="info"
				>
					<span data-remote-forgotten>{t("remote.forgotten.body", { names: state.forgotten.join(", ") })}</span>
				</Banner>
			)}
			<SettingsSection title={t("remote.host.title")}>
				<TailscaleRow phase={state.tailnet} />
				<SettingsSwitchRow
					checked={host.enabled}
					description={t("remote.host.toggleDesc")}
					disabled={toggleAction.busy}
					id="settings-remote-host"
					label={t("remote.host.toggle")}
					onCheckedChange={enabled =>
						void toggleAction.run(() =>
							mutate(() => window.omp.remote.setHostEnabled(enabled), t("remote.host.toggleFailed")),
						)
					}
				/>
				<DeviceNameRow name={host.name} />
				{host.enabled && (
					<>
						{host.keepAwake && host.keepingAwake && (
							<SettingsRow
								description={
									host.usedBy.length > 0 ? (
										<span data-remote-keep-awake-state>
											{t("remote.host.usedBy", { names: host.usedBy.join(", ") })}
										</span>
									) : undefined
								}
								id="settings-remote-keep-awake"
								label={t("remote.host.keepingAwake")}
							/>
						)}
						<SettingsRow
							control={
								!host.listenError && host.addresses.length > 0 ? (
									<ul className="flex flex-col items-end gap-1" data-remote-addresses>
										{host.addresses.map(address => (
											<li key={address}>
												<span className="inline-flex min-w-0 items-center gap-1">
													<span
														className="min-w-0 truncate font-mono text-sc-sm text-(--sc-text) select-all"
														data-copyable={address}
													>
														{address}
													</span>
													<CopyButton label={t("remote.copy", { value: address })} text={address} />
												</span>
											</li>
										))}
									</ul>
								) : undefined
							}
							label={t("remote.host.addresses")}
							status={
								host.listenError ? (
									<span className="text-(--sc-warning)" data-remote-port-in-use role="status">
										{t("remote.host.portInUse", { ports: host.listenError.ports.join(", ") })}
									</span>
								) : host.addresses.length === 0 ? (
									t("remote.host.noAddresses")
								) : undefined
							}
							tipOnly
						/>
						{mobileWeb && <ConfirmNewDevicesRow state={mobileWeb} />}
					</>
				)}
			</SettingsSection>
			{host.enabled && (
				<SettingsSection list title={t("remote.host.peers")}>
					{host.peers.length > 0 ? (
						<div className="flex flex-col gap-px" data-remote-peers>
							{host.peers.map((peer, index) => {
								const seen = peer.online
									? null
									: peer.lastSeenAt === null
										? t("remote.host.neverSeen")
										: t("remote.host.lastSeen", { time: peerSeen[index] ?? "" });
								const line = [
									seen,
									peerUsageLine(peer, t),
									peer.appVersion ? versionLabel(peer.appVersion, state.appVersion, t) : null,
								]
									.filter(Boolean)
									.join(" · ");
								return (
									<ListRow
										actions={
											<RenameButton
												name={peer.name}
												offline={!peer.online}
												onClick={() => setRenaming(`peer:${peer.deviceId}`)}
											/>
										}
										key={peer.deviceId}
										leading={<Monitor aria-hidden />}
										meta={
											<Badge dot variant={peer.online ? "success" : "muted"}>
												{t(peer.online ? "remote.state.online" : "remote.state.offline")}
											</Badge>
										}
										rowProps={{ "data-remote-peer": peer.deviceId }}
										secondary={
											<span className="min-w-0 truncate" data-peer-usage title={line}>
												{line}
											</span>
										}
										title={renameableTitle(
											`peer:${peer.deviceId}`,
											peer.name,
											next =>
												void mutate(
													() => window.omp.remote.renamePeer(peer.deviceId, next),
													t("remote.renameFailed"),
												),
										)}
										titleText={peer.name}
										trailing={
											<MenuButton
												align="end"
												icon={<MoreHorizontal />}
												items={[
													{
														id: "limits",
														label: t("remote.limits.button"),
														icon: Gauge,
														onSelect: () => setLimitsFor(peer.deviceId),
													},
													{
														id: "remove",
														label: t("remote.remove"),
														icon: Trash2,
														onSelect: () =>
															removeConfirm.ask({
																kind: "peer",
																deviceId: peer.deviceId,
																name: peer.name,
															}),
													},
													{
														id: "block",
														label: t("remote.block"),
														icon: Ban,
														danger: true,
														onSelect: () =>
															removeConfirm.ask({
																kind: "block",
																deviceId: peer.deviceId,
																name: peer.name,
															}),
													},
												]}
												label={t("remote.peerMenu", { name: peer.name })}
												size="sm"
											/>
										}
									/>
								);
							})}
						</div>
					) : (
						<p className="text-sc-sm text-(--sc-text-muted)">{t("remote.host.noPeers")}</p>
					)}
				</SettingsSection>
			)}
			{host.enabled && mobileWeb && <MobileWebAllowedUsers state={mobileWeb} />}
			{host.enabled && blocked && blocked.length > 0 && <MobileWebBlocked blocked={blocked} />}

			<SettingsSection title={t("remote.hosts.title")}>
				{hosts.length > 0 && (
					<div className="flex flex-col gap-px py-2" data-remote-hosts>
						{hosts.map(entry => {
							const ver = entry.appVersion ? versionLabel(entry.appVersion, state.appVersion, t) : null;
							return (
								<ListRow
									actions={
										<RenameButton
											name={entry.name}
											offline={entry.state !== "online"}
											onClick={() => setRenaming(`host:${entry.deviceId}`)}
										/>
									}
									key={entry.deviceId}
									leading={<Monitor aria-hidden />}
									meta={
										<Badge dot variant={LINK_BADGE[entry.state]}>
											{t(`remote.state.${entry.state}`)}
										</Badge>
									}
									rowProps={{ "data-remote-host": entry.deviceId }}
									secondary={
										entry.home || ver ? (
											<span data-remote-host-detail title={[ver, entry.home].filter(Boolean).join(" · ")}>
												{ver}
												{ver && entry.home ? " · " : null}
												{entry.home ? <span className="font-mono">{entry.home}</span> : null}
											</span>
										) : undefined
									}
									title={renameableTitle(
										`host:${entry.deviceId}`,
										entry.name,
										next =>
											void mutate(
												() => window.omp.remote.renameHost(entry.deviceId, next),
												t("remote.renameFailed"),
											),
									)}
									titleText={entry.name}
									trailing={
										<MenuButton
											align="end"
											icon={<MoreHorizontal />}
											items={[
												{
													id: "remove",
													label: t("remote.remove"),
													icon: Trash2,
													onSelect: () =>
														removeConfirm.ask({
															kind: "host",
															deviceId: entry.deviceId,
															name: entry.name,
														}),
												},
											]}
											label={t("remote.peerMenu", { name: entry.name })}
											size="sm"
										/>
									}
								/>
							);
						})}
					</div>
				)}
				<TailnetComputers ready={state.tailnet === "ready"} />
				<SettingsSwitchRow
					checked={hostAppearance}
					id="setting-remote-host-appearance"
					label={t("remote.hosts.useHostAppearance")}
					onCheckedChange={next => void setHostAppearance(next)}
					tipOnly
				/>
			</SettingsSection>
			<ConfirmDialog
				confirmLabel={t(removeConfirm.target?.kind === "block" ? "remote.block" : "remote.remove")}
				consequence={t(
					removeConfirm.target?.kind === "host"
						? "remote.removeHostBody"
						: removeConfirm.target?.kind === "block"
							? "remote.blockBody"
							: "remote.removePeerBody",
					{ name: removeConfirm.target?.name ?? "" },
				)}
				onCancel={removeConfirm.cancel}
				onConfirm={confirmRemove}
				open={removeConfirm.target !== null}
				title={t(removeConfirm.target?.kind === "block" ? "remote.blockTitle" : "remote.removeTitle", {
					name: removeConfirm.target?.name ?? "",
				})}
			/>
			<PeerLimitsDialog
				key={limitsFor ?? ""}
				onClose={() => setLimitsFor(null)}
				onSave={(deviceId, limits) =>
					mutate(() => window.omp.remote.setPeerLimits(deviceId, limits), t("remote.limits.saveFailed"))
				}
				peer={host.peers.find(peer => peer.deviceId === limitsFor) ?? null}
			/>
		</div>
	);
}
