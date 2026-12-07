import { ArrowRightLeft, Globe, KeyRound, Play, RotateCw, Square, SquareTerminal, Trash2 } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useState } from "react";
import {
	SSH_GRACE_DEFAULT_MS,
	type SshAgentStatus,
	type SshForward,
	type SshTarget,
	type SshToolsRequest,
	type SshToolsState,
} from "../../../shared/ssh-tools";
import { useT } from "../../lib/i18n";
import { PLATFORM } from "../../lib/keymap";
import { useNowTick } from "../../lib/now-tick";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Badge, type BadgeVariant, Banner, Button, Card, IconButton, Input, Select, SwitchField } from "../common";
import { useAsyncAction } from "./shared";

const GRACE_OPTIONS: readonly (readonly [number, string])[] = [
	[60_000, "ssh.tools.grace.minute"],
	[10 * 60_000, "ssh.tools.grace.tenMinutes"],
	[SSH_GRACE_DEFAULT_MS, "ssh.tools.grace.hour"],
	[24 * 60 * 60_000, "ssh.tools.grace.day"],
	[7 * 24 * 60 * 60_000, "ssh.tools.grace.week"],
];
const STATUS_BADGE: Record<SshForward["status"]["kind"], BadgeVariant> = {
	connecting: "muted",
	up: "success",
	retrying: "warning",
	stopped: "muted",
	hostKeyChanged: "error",
};

export function SshAgentRow({ lead, trail }: { lead?: ReactNode; trail?: ReactNode }) {
	const t = useT();
	const [status, setStatus] = useState<SshAgentStatus | null>(null);
	const agentAction = useAsyncAction();
	const read = useCallback(() => window.omp.sshTools.agent().catch(() => null), []);

	useEffect(() => {
		let live = true;
		void read().then(result => {
			if (live && result) setStatus(result);
		});
		return () => {
			live = false;
		};
	}, [read]);

	const act = async (action: "createKey" | "loadKeys") => {
		await agentAction.run(() => window.omp.sshTools.command({ action }), t("ssh.tools.failed"));
		const result = await read();
		if (result) setStatus(result);
	};

	if (!status) {
		return lead || trail ? (
			<div className="flex flex-wrap items-center gap-2">
				{lead}
				{trail}
			</div>
		) : null;
	}
	return (
		<div className="flex flex-col items-start gap-2" data-ssh-agent={status.agent}>
			<div className="flex w-full flex-wrap items-center gap-2">
				{lead}
				<Badge dot variant={status.agent === "available" ? "success" : "warning"}>
					{status.agent === "available"
						? t("ssh.tools.agent.keys", { count: status.agentKeys.length })
						: t(status.agent === "none" ? "ssh.tools.agent.none" : "ssh.tools.agent.error")}
				</Badge>
				<Badge>{t("ssh.tools.agent.files", { count: status.keyFiles.length })}</Badge>
				{trail}
			</div>
			{status.keyFiles.length === 0 && status.keygen && (
				<Banner className="w-full" title={t("ssh.tools.agent.noKey")}>
					<Button disabled={agentAction.busy} onClick={() => void act("createKey")} size="sm">
						{t("ssh.tools.agent.createKey")}
					</Button>
				</Banner>
			)}
			{status.agent !== "available" && status.keyFiles.length > 0 && PLATFORM === "windows" && (
				<p className="text-sc-md text-(--sc-text-muted)">{t("ssh.tools.agent.startWindows")}</p>
			)}
			{status.agent !== "none" && status.agentKeys.length === 0 && status.keyFiles.length > 0 && (
				<Button
					className="self-end"
					disabled={agentAction.busy}
					onClick={() => void act("loadKeys")}
					size="sm"
					variant="secondary"
				>
					{t("ssh.tools.agent.loadKeys")}
				</Button>
			)}
		</div>
	);
}

export function SshForwardsPanel({ target }: { target: SshTarget }) {
	const t = useT();
	const [state, setState] = useState<SshToolsState | null>(null);
	const [port, setPort] = useState("");
	useEffect(() => {
		const unsubscribe = window.omp.sshTools.onState(setState);
		void window.omp.sshTools.command({ action: "state" }).then(setState, () => {});
		return unsubscribe;
	}, []);
	const send = useCallback(
		async (request: SshToolsRequest) => {
			try {
				setState(await window.omp.sshTools.command(request));
			} catch (error) {
				toastError({ title: t("ssh.tools.failed"), error });
			}
		},
		[t],
	);

	const forwards = state?.forwards.filter(entry => entry.server === target.name) ?? [];
	const watch = state?.watches.find(entry => entry.server === target.name);
	const now = useNowTick(forwards.some(entry => entry.status.kind === "retrying"));
	const remotePort = Number(port);
	const validPort = Number.isInteger(remotePort) && remotePort >= 1 && remotePort <= 65535;
	const forward = (remote: number) => void send({ action: "forward", target, remotePort: remote });

	return (
		<section aria-label={t("ssh.tools.forwards")} className="mt-4 border-t border-(--sc-line) pt-3" data-ssh-forwards>
			<div className="mb-2 flex items-center gap-2">
				<h4 className="flex min-w-0 flex-1 items-center gap-1.5 text-sc-sm font-semibold text-(--sc-text)">
					<ArrowRightLeft aria-hidden className="size-(--sc-icon-sm)" />
					{t("ssh.tools.forwards")}
				</h4>
				<Button
					data-ssh-open-terminal
					icon={<SquareTerminal />}
					onClick={() => useUiStore.getState().newTerminal({ scratch: true, ssh: target })}
					size="sm"
					variant="secondary"
				>
					{t("ssh.tools.openTerminal")}
				</Button>
			</div>
			{forwards.length > 0 && (
				<ul className="mb-2 flex flex-col gap-1.5">
					{forwards.map(entry => {
						const { status } = entry;
						const error = status.kind === "retrying" || status.kind === "stopped" ? status.error : null;
						const statusText =
							status.kind === "retrying"
								? t("ssh.tools.status.retrying", {
										seconds: Math.max(0, Math.ceil((status.at - now) / 1000)),
										attempt: status.attempt,
									})
								: t(`ssh.tools.status.${status.kind}`);
						return (
							<Card
								as="li"
								className="flex flex-col gap-1 px-2 py-1.5"
								data-ssh-forward={entry.remotePort}
								key={entry.id}
								padding="none"
							>
								<div className="flex min-w-0 items-center gap-2">
									<span className="min-w-0 flex-1 truncate font-mono text-sc-xs text-(--sc-text)">
										{t("ssh.tools.forwardLine", { local: entry.localPort, remote: entry.remotePort })}
									</span>
									<Badge dot variant={STATUS_BADGE[status.kind]}>
										{statusText}
									</Badge>
									{status.kind === "up" && (
										<IconButton
											icon={<Globe />}
											label={t("ssh.tools.openPreview", { port: entry.localPort })}
											onClick={() =>
												useUiStore.getState().openPreview(`http://localhost:${entry.localPort}/`)
											}
											size="sm"
										/>
									)}
									{status.kind === "retrying" || status.kind === "stopped" ? (
										<IconButton
											icon={status.kind === "retrying" ? <RotateCw /> : <Play />}
											label={t(status.kind === "retrying" ? "ssh.tools.reconnectNow" : "ssh.tools.start", {
												port: entry.localPort,
											})}
											onClick={() => void send({ action: "reconnect", id: entry.id })}
											size="sm"
										/>
									) : status.kind !== "hostKeyChanged" ? (
										<IconButton
											icon={<Square />}
											label={t("ssh.tools.stop", { port: entry.localPort })}
											onClick={() => void send({ action: "stop", id: entry.id })}
											size="sm"
										/>
									) : null}
									<IconButton
										icon={<Trash2 />}
										label={t("ssh.tools.remove", { port: entry.localPort })}
										onClick={() => void send({ action: "remove", id: entry.id })}
										size="sm"
									/>
								</div>
								{error && <p className="text-sc-md break-words text-(--sc-text-muted)">{error}</p>}
								{status.kind === "hostKeyChanged" && (
									<Banner
										actions={
											<Button
												icon={<KeyRound />}
												onClick={() => void send({ action: "forgetHostKey", target })}
												size="sm"
											>
												{t("ssh.tools.forgetKey")}
											</Button>
										}
										title={t("ssh.tools.keyChanged")}
										variant="danger"
									>
										{status.detail}
									</Banner>
								)}
							</Card>
						);
					})}
				</ul>
			)}
			<form
				className="flex items-end gap-2"
				onSubmit={event => {
					event.preventDefault();
					if (!validPort) return;
					forward(remotePort);
					setPort("");
				}}
			>
				<Input
					className="w-32"
					controlSize="sm"
					inputMode="numeric"
					label={t("ssh.tools.remotePort")}
					onChange={event => setPort(event.target.value)}
					placeholder="3000"
					value={port}
				/>
				<Button disabled={!validPort} size="sm" type="submit">
					{t("ssh.tools.forward")}
				</Button>
			</form>
			<div className="mt-3 flex items-center justify-between gap-2">
				<SwitchField
					checked={Boolean(watch)}
					className="min-w-0 flex-1"
					label={t("ssh.tools.watch")}
					onCheckedChange={on => void send({ action: "watch", target, on })}
				/>
				<Select
					aria-label={t("ssh.tools.grace")}
					className="w-auto"
					controlSize="sm"
					onChange={event => void send({ action: "setGrace", ms: Number(event.target.value) })}
					options={GRACE_OPTIONS.map(([ms, key]) => ({ value: String(ms), label: t(key) }))}
					value={String(state?.graceMs ?? SSH_GRACE_DEFAULT_MS)}
				/>
			</div>
			{watch && (
				<div className="mt-2" data-ssh-ports>
					{watch.error ? (
						<p className="text-sc-md text-(--sc-danger)">{watch.error}</p>
					) : watch.loading || watch.ports.length === 0 ? (
						<p className="text-sc-md text-(--sc-text-muted)">
							{t(watch.loading ? "ssh.tools.ports.loading" : "ssh.tools.ports.none")}
						</p>
					) : (
						<ul aria-label={t("ssh.tools.ports")} className="flex flex-wrap gap-1.5">
							{watch.ports.map(open => {
								const forwarded = forwards.some(entry => entry.remotePort === open);
								const fresh = watch.opened.includes(open);
								return (
									<li key={open}>
										<Button
											aria-label={t("ssh.tools.forwardPort", { port: open })}
											disabled={forwarded}
											onClick={() => forward(open)}
											size="sm"
											variant={fresh ? "primary" : "secondary"}
										>
											<span className="font-mono">{open}</span>
											{fresh && <span className="ms-1">{t("ssh.tools.ports.new")}</span>}
										</Button>
									</li>
								);
							})}
						</ul>
					)}
				</div>
			)}
		</section>
	);
}
