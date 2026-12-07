/**
 * The Preview's start page: home page, session dev servers, active SSH forwards,
 * running simulators/devices, and recent Preview visits.
 */
import { Globe, History, House, type LucideIcon, Network, Server, Smartphone, X } from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { type PreviewDevice, type PreviewHistoryEntry, portAddress } from "../../../shared/preview";
import type { SshForward } from "../../../shared/ssh-tools";
import { hostPortUrl, hostTabCannotOpen } from "../../lib/host-ports";
import { useT } from "../../lib/i18n";
import { useSessionPorts, useSessionPortsPoll } from "../../stores/session-ports";
import { toastError } from "../../stores/toast";
import { Button, EmptyState, IconButton, LinkButton, ListRow, SectionLabel } from "../common";
import { useRunningDevices } from "./PreviewDevice";

const RECENT_SITES = 6;
type RowExtra = { tooltip?: string; disabled?: boolean; actions?: ReactNode };

function startRow(
	key: string,
	Icon: LucideIcon,
	title: string,
	description: string,
	onClick: () => void,
	extra?: RowExtra,
) {
	return (
		<li key={key}>
			<ListRow
				actionCount={extra?.actions ? 1 : undefined}
				actions={extra?.actions}
				description={description}
				disabled={extra?.disabled}
				leading={<Icon aria-hidden className="size-(--sc-icon-sm)" />}
				onClick={onClick}
				size="sm"
				title={title}
				tooltip={extra?.tooltip}
			/>
		</li>
	);
}

export function PreviewStart({
	tabId,
	home,
	remote,
	worktree,
	onOpen,
	onDevice,
	onEnterUrl,
}: {
	tabId: string | null;
	home: string | null;
	remote: boolean;
	worktree: string | null;
	onOpen: (url: string) => void;
	onDevice: (device: PreviewDevice) => void;
	onEnterUrl: () => void;
}) {
	const t = useT();
	const ts = (key: string, params?: Record<string, string | number>) => t(`panel.preview.start.${key}`, params);
	useSessionPortsPoll(tabId ? [tabId] : []);
	const servers = useSessionPorts(tabId)
		.flatMap(p => p.ports.map(port => ({ port, name: p.name })))
		.sort((a, b) => a.port - b.port);
	const devices = useRunningDevices(true);
	const [forwards, setForwards] = useState<SshForward[]>([]);
	const [recent, setRecent] = useState<PreviewHistoryEntry[]>([]);

	useEffect(() => {
		if (remote) return;
		window.omp.sshTools.command({ action: "state" }).then(
			s => setForwards(s.forwards),
			() => undefined,
		);
		return window.omp.sshTools.onState(s => setForwards(s.forwards));
	}, [remote]);

	const readRecent = () =>
		window.omp.preview.history({ action: "list", query: "", limit: RECENT_SITES }).then(setRecent, () => undefined);
	// biome-ignore lint/correctness/useExhaustiveDependencies: read once when the page shows
	useEffect(() => {
		void readRecent();
	}, []);

	const runHistory = (req: { action: "clear" } | { action: "remove"; url: string }) =>
		void window.omp.preview.history(req).then(readRecent, () => undefined);

	const sections: Array<{ name: string; label: string; action?: ReactNode; rows: ReactNode[] }> = [
		{
			name: "home",
			label: t("panel.preview.home"),
			rows: home
				? [
						startRow("home", House, new URL(home).host, home, () => onOpen(home), {
							disabled: remote && hostTabCannotOpen(home),
							tooltip: home,
						}),
					]
				: [],
		},
		{
			name: "servers",
			label: ts("servers"),
			rows: servers.map(({ port, name }) => {
				const url = portAddress(port, worktree);
				const open = () => {
					if (!remote) onOpen(url);
					else if (tabId)
						hostPortUrl(tabId, port).then(onOpen, (error: unknown) =>
							toastError({ title: ts("remoteFailed"), error }),
						);
				};
				return startRow(
					String(port),
					Server,
					`:${port}`,
					`${remote ? ts("onHost") : new URL(url).host} · ${name}`,
					open,
					{
						tooltip: remote ? ts("remoteServer") : url,
					},
				);
			}),
		},
		{
			name: "forwards",
			label: ts("forwards"),
			rows: forwards
				.filter(f => f.status.kind === "up")
				.map(f => {
					const url = portAddress(f.localPort);
					return startRow(
						f.id,
						Network,
						`:${f.localPort}`,
						ts("forward", { server: f.server, port: f.remotePort }),
						() => onOpen(url),
						{ tooltip: url },
					);
				}),
		},
		{
			name: "devices",
			label: ts("devices"),
			rows: devices.map(d =>
				startRow(`${d.platform}:${d.id}`, Smartphone, d.name, ts(d.platform === "ios" ? "ios" : "android"), () =>
					onDevice(d),
				),
			),
		},
		{
			name: "recent",
			label: ts("recent"),
			action: (
				<LinkButton onClick={() => runHistory({ action: "clear" })} tone="muted">
					{ts("clear")}
				</LinkButton>
			),
			rows: recent.map(e =>
				startRow(e.url, History, e.title || new URL(e.url).host, e.url, () => onOpen(e.url), {
					disabled: remote && !e.url.startsWith("https:"),
					tooltip: e.url,
					actions: (
						<IconButton
							icon={<X />}
							label={ts("remove", { title: e.title || e.url })}
							onClick={() => runHistory({ action: "remove", url: e.url })}
							size="sm"
						/>
					),
				}),
			),
		},
	];

	if (sections.every(s => s.rows.length === 0)) {
		return (
			<EmptyState
				actions={
					<Button onClick={onEnterUrl} size="sm" variant="secondary">
						{t("panel.preview.enterUrl")}
					</Button>
				}
				icon={<Globe />}
				size="sm"
				title={t("panel.preview.empty")}
			/>
		);
	}

	return (
		<div className="flex h-full min-h-0 flex-col gap-4 overflow-y-auto p-3" data-preview-start>
			{sections.map(
				s =>
					s.rows.length > 0 && (
						<section
							aria-labelledby={`preview-start-${s.name}`}
							key={s.name}
							{...{ [`data-preview-start-${s.name}`]: true }}
						>
							<SectionLabel action={s.action} id={`preview-start-${s.name}`}>
								{s.label}
							</SectionLabel>
							<ul className="mt-1">{s.rows}</ul>
						</section>
					),
			)}
			<div>
				<Button onClick={onEnterUrl} size="sm" variant="ghost">
					{t("panel.preview.enterUrl")}
				</Button>
			</div>
		</div>
	);
}
