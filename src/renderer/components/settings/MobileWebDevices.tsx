import { Ban, Gauge, MoreHorizontal, Pencil, Smartphone, Trash2, UserRound } from "lucide-react";
import { useId, useRef, useState } from "react";
import type { PeerLimits, PeerView } from "../../../shared/ipc-types";
import {
	type MobileWebState,
	WEB_GRANT_PRESETS,
	type WebBlockedInfo,
	type WebDeviceInfo,
	type WebGrantPreset,
	webDeviceTier,
} from "../../../shared/mobile-web";
import { WEB_PERMISSIONS, type WebPermission } from "../../../shared/web-protocol";
import { formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { useTimeAgo } from "../../lib/now-tick";
import { mobileWebCommand, mobileWebDeviceAction, mobileWebUnblock } from "../../stores/mobile-web";
import { Badge, Button, ConfirmDialog, IconButton, Input, ListRow, MenuButton, Select, Switch } from "../common";
import { SettingsSection, SettingsSwitchRow } from "./SettingsLayout";
import { FormModal, onDraftKeyDown, type Translate, useAsyncAction, useConfirm } from "./shared";

export function DeviceNameField({
	name,
	onSave,
	onDone,
}: {
	name: string;
	onSave: (next: string) => void;
	onDone: () => void;
}) {
	const t = useT();
	const [draft, setDraft] = useState(name);
	const cancelled = useRef(false);
	return (
		<Input
			aria-label={t("remote.host.name")}
			autoFocus
			controlSize="sm"
			data-device-rename
			maxLength={64}
			onBlur={event => {
				const next = event.currentTarget.value.trim();
				if (!cancelled.current && next && next !== name) onSave(next);
				onDone();
			}}
			onChange={event => setDraft(event.target.value)}
			onKeyDown={event =>
				onDraftKeyDown(event, { discardRef: cancelled, onEnter: target => target.blur(), onEscape: onDone })
			}
			value={draft}
		/>
	);
}

function parseLimit(raw: string): number | undefined | null {
	const trimmed = raw.trim().replaceAll(",", "");
	if (trimmed === "") return undefined;
	if (!/^\d+$/.test(trimmed)) return null;
	const value = Number(trimmed);
	return Number.isSafeInteger(value) ? value : null;
}

export function peerUsageLine(peer: Pick<PeerView, "limits" | "usage">, t: Translate): string | null {
	const { requestsPerDay, tokensPerDay } = peer.limits;
	if (requestsPerDay === undefined && tokensPerDay === undefined) {
		return peer.usage.requests > 0 || peer.usage.tokens > 0
			? t("remote.limits.today", { requests: peer.usage.requests, tokens: formatTokens(peer.usage.tokens) })
			: null;
	}
	return t("remote.limits.todayOf", {
		requests: peer.usage.requests,
		requestsLimit: requestsPerDay ?? "∞",
		tokens: formatTokens(peer.usage.tokens),
		tokensLimit: tokensPerDay === undefined ? "∞" : formatTokens(tokensPerDay),
	});
}

export function PeerLimitsDialog({
	peer,
	onClose,
	onSave,
}: {
	peer: Pick<PeerView, "deviceId" | "name" | "limits" | "usage"> | null;
	onClose: () => void;
	onSave: (deviceId: string, limits: PeerLimits) => Promise<void>;
}) {
	const t = useT();
	const [requests, setRequests] = useState(peer?.limits.requestsPerDay?.toString() ?? "");
	const [tokens, setTokens] = useState(peer?.limits.tokensPerDay?.toString() ?? "");
	const saveAction = useAsyncAction();
	const requestsLimit = parseLimit(requests);
	const tokensLimit = parseLimit(tokens);
	const valid = requestsLimit !== null && tokensLimit !== null;
	const save = async () => {
		if (!peer || !valid) return;
		await saveAction.run(async () => {
			await onSave(peer.deviceId, {
				...(requestsLimit !== undefined ? { requestsPerDay: requestsLimit } : {}),
				...(tokensLimit !== undefined ? { tokensPerDay: tokensLimit } : {}),
			});
			onClose();
		});
	};
	return (
		<FormModal
			formProps={{ "data-peer-limits": true }}
			onClose={onClose}
			onSubmit={save}
			open={peer !== null}
			saving={saveAction.busy}
			submitDisabled={!valid}
			submitLabel={t("common.save")}
			title={peer ? t("remote.limits.title", { name: peer.name }) : ""}
		>
			{(
				[
					["requests", requests, setRequests, requestsLimit],
					["tokens", tokens, setTokens, tokensLimit],
				] as const
			).map(([field, value, setValue, parsed]) => (
				<Input
					error={parsed === null ? t("remote.limits.invalid") : undefined}
					hint={t(`remote.limits.${field}Hint`)}
					inputMode="numeric"
					key={field}
					label={t(`remote.limits.${field}`)}
					onChange={event => setValue(event.target.value)}
					placeholder={t("remote.limits.none")}
					value={value}
				/>
			))}
			{peer && (
				<p className="text-sc-md text-(--sc-text-muted)">
					{t("remote.limits.today", {
						requests: peer.usage.requests,
						tokens: formatTokens(peer.usage.tokens),
					})}
				</p>
			)}
		</FormModal>
	);
}

/**
 * The one "approve new devices on this computer" switch, for phones (Mobile web) and computers (Momo sharing)
 * alike: pref `mobileWeb.confirmNewDevices`, written through Mobile web and read by `remote/devices.ts`. Sharing's
 * section shows it while sharing is on, Mobile web's only otherwise, so one switch is on screen.
 */
export function ConfirmNewDevicesRow({ state }: { state: MobileWebState }) {
	const t = useT();
	return (
		<SettingsSwitchRow
			checked={state.confirmNewDevices}
			description={t("mobileWeb.confirmNewDesc")}
			tipOnly
			id="settings-mobile-web-confirm"
			label={t("mobileWeb.confirmNew")}
			onCheckedChange={on =>
				void mobileWebCommand({ action: "set-confirm-new-devices", on }, t("mobileWeb.toggleFailed"))
			}
		/>
	);
}

const PRESET_NAMES = Object.keys(WEB_GRANT_PRESETS) as WebGrantPreset[];

/** One paired device: its row, its access tier and its permissions. */
function DeviceRow({
	device,
	onLimits,
	onRevoke,
}: {
	device: WebDeviceInfo;
	onLimits: () => void;
	onRevoke: () => void;
}) {
	const t = useT();
	const [renaming, setRenaming] = useState(false);
	const tier = webDeviceTier(device.grants);
	const seenAgo = useTimeAgo(device.lastSeenAt);
	const seen = device.lastSeenAt === null ? t("remote.host.neverSeen") : t("remote.host.lastSeen", { time: seenAgo });
	const parts = [
		seen,
		device.tailscaleLogin ? t("mobileWeb.devices.user", { user: device.tailscaleLogin }) : "",
		peerUsageLine(device, t) ?? "",
	].filter(Boolean);
	const line = parts.join(" · ");

	const setGrants = (grants: readonly WebPermission[]) =>
		void mobileWebDeviceAction(
			() => window.omp.mobileWeb.devices.setGrants(device.id, [...grants]),
			t("mobileWeb.grantsFailed"),
		);
	const toggle = (permission: WebPermission, on: boolean) =>
		setGrants(WEB_PERMISSIONS.filter(entry => (entry === permission ? on : device.grants.includes(entry))));

	return (
		<div data-web-device={device.id}>
			<ListRow
				actions={
					<IconButton
						icon={<Pencil />}
						label={t("mobileWeb.devices.rename", { name: device.name })}
						onClick={() => setRenaming(true)}
						size="sm"
					/>
				}
				secondary={
					<span className="min-w-0 truncate" data-device-line title={line}>
						{line}
					</span>
				}
				leading={<Smartphone aria-hidden />}
				meta={
					<span className="flex items-center gap-1.5">
						<Badge dot variant={device.connected ? "success" : "muted"}>
							{t(device.connected ? "remote.state.online" : "remote.state.offline")}
						</Badge>
						<Badge variant={tier === "full" ? "default" : "info"}>{t(`mobileWeb.tier.${tier}`)}</Badge>
					</span>
				}
				title={
					renaming ? (
						<DeviceNameField
							name={device.name}
							onDone={() => setRenaming(false)}
							onSave={next =>
								void mobileWebDeviceAction(
									() => window.omp.mobileWeb.devices.rename(device.id, next),
									t("mobileWeb.devices.renameFailed"),
								)
							}
						/>
					) : (
						device.name
					)
				}
				titleText={device.name}
				trailing={
					// Limits and Block sit behind one overflow button, like every collection in Settings.
					<MenuButton
						align="end"
						icon={<MoreHorizontal />}
						items={[
							{ id: "limits", label: t("remote.limits.button"), icon: Gauge, onSelect: onLimits },
							{ id: "block", label: t("mobileWeb.devices.revoke"), icon: Ban, danger: true, onSelect: onRevoke },
						]}
						label={t("remote.peerMenu", { name: device.name })}
						size="sm"
					/>
				}
			/>
			<div className="flex min-w-0 flex-col gap-1 pr-2 pb-2 pl-9">
				<Select
					aria-label={t("mobileWeb.tier.label", { name: device.name })}
					controlSize="sm"
					data-web-device-tier
					onChange={event => {
						const preset = PRESET_NAMES.find(name => name === event.target.value);
						if (preset) setGrants(WEB_GRANT_PRESETS[preset]);
					}}
					options={[
						...PRESET_NAMES.map(name => ({ value: name, label: t(`mobileWeb.tier.${name}`) })),
						...(tier === "custom"
							? [{ value: "custom", label: t("mobileWeb.tier.custom"), disabled: true }]
							: []),
					]}
					value={tier}
				/>
				<details className="min-w-0 text-sc-sm" data-web-device-permissions>
					<summary className="cursor-pointer py-0.5 text-sc-xs text-(--sc-text-muted)">
						{t("mobileWeb.perms")}
					</summary>
					<ul className="mt-1 flex flex-col gap-1">
						{WEB_PERMISSIONS.map(permission => (
							<li className="flex items-center justify-between gap-3" key={permission}>
								<span className="min-w-0 break-words text-(--sc-text-secondary)">
									{t(`mobileWeb.perm.${permission}`)}
								</span>
								<Switch
									checked={device.grants.includes(permission)}
									label={t("mobileWeb.perm.label", {
										name: device.name,
										permission: t(`mobileWeb.perm.${permission}`),
									})}
									onCheckedChange={on => toggle(permission, on)}
									size="sm"
								/>
							</li>
						))}
					</ul>
				</details>
			</div>
		</div>
	);
}

export function MobileWebDevices({ devices }: { devices: WebDeviceInfo[] }) {
	const t = useT();
	const [limitsFor, setLimitsFor] = useState<string | null>(null);
	const revoke = useConfirm<WebDeviceInfo>();
	const limited = devices.find(device => device.id === limitsFor);
	return (
		<SettingsSection title={t("mobileWeb.devices.title")}>
			{devices.length > 0 ? (
				<div className="flex flex-col gap-px py-2" data-mobile-web-devices>
					{devices.map(device => (
						<DeviceRow
							device={device}
							key={device.id}
							onLimits={() => setLimitsFor(device.id)}
							onRevoke={() => revoke.ask(device)}
						/>
					))}
				</div>
			) : (
				<p className="py-3 text-sc-sm text-(--sc-text-muted)">{t("mobileWeb.devices.empty")}</p>
			)}
			<ConfirmDialog
				confirmLabel={t("mobileWeb.devices.revoke")}
				consequence={
					revoke.target?.blockScope === "login"
						? t("mobileWeb.devices.revokeBodyLogin", {
								name: revoke.target.name,
								user: revoke.target.tailscaleLogin ?? "",
							})
						: t("mobileWeb.devices.revokeBody", { name: revoke.target?.name ?? "" })
				}
				onCancel={revoke.cancel}
				onConfirm={() =>
					revoke.confirm(
						target =>
							void mobileWebDeviceAction(
								() => window.omp.mobileWeb.devices.revoke(target.id),
								t("mobileWeb.devices.revokeFailed"),
							),
					)
				}
				open={revoke.target !== null}
				title={t("mobileWeb.devices.revokeTitle", { name: revoke.target?.name ?? "" })}
			/>
			<PeerLimitsDialog
				key={limitsFor ?? ""}
				onClose={() => setLimitsFor(null)}
				onSave={async (deviceId, limits) => {
					await mobileWebDeviceAction(
						() => window.omp.mobileWeb.devices.setLimits(deviceId, limits),
						t("remote.limits.saveFailed"),
					);
				}}
				peer={
					limited
						? { deviceId: limited.id, name: limited.name, limits: limited.limits, usage: limited.usage }
						: null
				}
			/>
		</SettingsSection>
	);
}

/** The blocks: a device (its node) or every device of a login, each with Unblock. */
export function MobileWebBlocked({ blocked }: { blocked: WebBlockedInfo[] }) {
	const t = useT();
	return (
		<SettingsSection list title={t("mobileWeb.blocked.title")}>
			<div className="flex flex-col gap-px py-2" data-mobile-web-blocked>
				{blocked.map(entry => {
					const user = entry.tailscaleLogin ?? "";
					const line =
						entry.scope === "login"
							? t("mobileWeb.blocked.login", { user })
							: t("mobileWeb.blocked.node", { user });
					return (
						<div data-web-blocked={entry.id} key={entry.id}>
							<ListRow
								secondary={<span title={line}>{line}</span>}
								leading={<Ban aria-hidden />}
								title={entry.name}
								titleText={entry.name}
								trailing={
									<Button
										aria-label={t("mobileWeb.blocked.unblockLabel", { name: entry.name })}
										data-web-unblock
										onClick={() => void mobileWebUnblock(entry.id, t("mobileWeb.blocked.failed"))}
										size="sm"
										variant="ghost"
									>
										{t("mobileWeb.blocked.unblock")}
									</Button>
								}
							/>
						</div>
					);
				})}
			</div>
		</SettingsSection>
	);
}

/** The Tailscale logins that may open the page; this computer's own login stays. */
export function MobileWebAllowedUsers({ state }: { state: MobileWebState }) {
	const t = useT();
	const inputId = useId();
	const [draft, setDraft] = useState("");
	const { busy: saving, run } = useAsyncAction();
	const own = state.user?.trim().toLowerCase() ?? null;
	const save = (users: string[]) =>
		run(() => mobileWebCommand({ action: "set-allowed-users", users }, t("mobileWeb.users.failed")));
	const add = async () => {
		const login = draft.trim();
		if (!login || saving) return;
		setDraft("");
		if (state.allowedUsers.some(entry => entry.trim().toLowerCase() === login.toLowerCase())) return;
		await save([...state.allowedUsers, login]);
	};
	return (
		// The explanation sits behind the title's (i): a collection never opens with a paragraph.
		<SettingsSection list title={t("mobileWeb.users.title")}>
			<ul className="flex flex-col gap-px py-2" data-mobile-web-users>
				{state.allowedUsers.map(user => {
					const isOwn = user.trim().toLowerCase() === own;
					return (
						<li data-mobile-web-user={user} key={user}>
							<ListRow
								leading={<UserRound aria-hidden />}
								meta={isOwn ? <Badge variant="muted">{t("mobileWeb.users.you")}</Badge> : undefined}
								title={user}
								titleText={user}
								trailing={
									isOwn ? undefined : (
										<MenuButton
											align="end"
											disabled={saving}
											icon={<MoreHorizontal />}
											items={[
												{
													id: "remove",
													label: t("remote.remove"),
													icon: Trash2,
													onSelect: () => void save(state.allowedUsers.filter(entry => entry !== user)),
												},
											]}
											label={t("mobileWeb.users.remove", { user })}
											size="sm"
										/>
									)
								}
							/>
						</li>
					);
				})}
			</ul>
			<form
				className="flex min-w-0 items-center gap-2"
				onSubmit={event => {
					event.preventDefault();
					void add();
				}}
			>
				<Input
					aria-label={t("mobileWeb.users.add")}
					className="min-w-0 flex-1"
					controlSize="sm"
					data-mobile-web-user-input
					id={inputId}
					onChange={event => setDraft(event.target.value)}
					onKeyDown={event => {
						if (isImeKeyEvent(event) && event.key === "Enter") event.preventDefault();
					}}
					placeholder={t("mobileWeb.users.placeholder")}
					value={draft}
				/>
				<Button
					data-mobile-web-user-add
					disabled={draft.trim() === "" || saving}
					size="sm"
					type="submit"
					variant="secondary"
				>
					{t("mobileWeb.users.addButton")}
				</Button>
			</form>
		</SettingsSection>
	);
}
