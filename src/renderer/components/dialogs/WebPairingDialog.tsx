/** Desktop-only approval dialog for new Mobile web / computer pairing requests. */
import { useEffect, useState } from "react";
import {
	WEB_GRANT_PRESETS,
	type WebGrantPreset,
	type WebPairingRequest,
	webDeviceTier,
} from "../../../shared/mobile-web";
import { useT } from "../../lib/i18n";
import { Modal, Select } from "../common";
import { DialogFooterActions, useBusyAction } from "./picker-shell";

const PRESET_NAMES = Object.keys(WEB_GRANT_PRESETS) as WebGrantPreset[];

function PairingRequestDialog({
	request,
	onAnswered,
}: {
	request: WebPairingRequest;
	onAnswered: (id: string) => void;
}) {
	const t = useT();
	const proposed = webDeviceTier(request.grants);
	const [tier, setTier] = useState<string>(proposed);
	const { busy, run } = useBusyAction();

	const respond = (approve: boolean) =>
		run(t("mobileWeb.request.failed"), async () => {
			const preset = PRESET_NAMES.find(name => name === tier);
			try {
				await window.omp.mobileWeb.pairing.respond({
					id: request.id,
					approve,
					...(approve && preset ? { grants: [...WEB_GRANT_PRESETS[preset]] } : {}),
				});
			} finally {
				onAnswered(request.id);
			}
		});

	const computer = request.kind === "computer";
	const details: Array<[string, string | null | undefined]> = [
		[t("mobileWeb.request.device"), request.name],
		[!computer ? t("mobileWeb.request.browser") : "", !computer ? request.userAgent : undefined],
		[t("mobileWeb.request.user"), request.tailscaleLogin],
		[t("mobileWeb.request.address"), request.ip],
	];

	return (
		<Modal
			footer={
				<DialogFooterActions
					cancelLabel={t("mobileWeb.request.decline")}
					cancelProps={{ disabled: busy }}
					cancelVariant="secondary"
					onCancel={() => void respond(false)}
					submitLabel={t("mobileWeb.request.approve")}
					submitProps={{
						autoFocus: true,
						"data-web-pairing-approve": "",
						loading: busy,
						onClick: () => void respond(true),
					}}
				/>
			}
			onClose={() => void respond(false)}
			open
			size="sm"
			title={t(computer ? "mobileWeb.request.computerTitle" : "mobileWeb.request.title", { name: request.name })}
		>
			<div className="mb-2 text-sc-sm text-(--sc-text-muted)">
				{t(computer ? "mobileWeb.request.computerBody" : "mobileWeb.request.body")}
			</div>
			<div className="flex flex-col gap-3" data-web-pairing-request={request.id}>
				<dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sc-sm">
					{details.map(([label, value]) =>
						value ? (
							<div className="contents" key={label}>
								<dt className="text-(--sc-text-muted)">{label}</dt>
								<dd className="min-w-0 break-words text-(--sc-text) select-text">{value}</dd>
							</div>
						) : null,
					)}
				</dl>
				{!computer && (
					<Select
						controlSize="sm"
						label={t("mobileWeb.request.access")}
						onChange={e => setTier(e.target.value)}
						options={[
							...PRESET_NAMES.map(name => ({ value: name, label: t(`mobileWeb.tier.${name}`) })),
							...(proposed === "custom" ? [{ value: "custom", label: t("mobileWeb.tier.custom") }] : []),
						]}
						value={tier}
					/>
				)}
			</div>
		</Modal>
	);
}

export interface WebPairingDialogProps {
	requests?: readonly WebPairingRequest[];
	onAnswered?: (id: string) => void;
}

export function WebPairingDialog({ requests: controlled, onAnswered }: WebPairingDialogProps = {}) {
	const [ownRequests, setOwnRequests] = useState<WebPairingRequest[]>([]);
	useEffect(() => {
		if (controlled !== undefined) return;
		return window.omp.mobileWeb.pairing.onRequest(req =>
			setOwnRequests(q => [...q.filter(e => e.id !== req.id), req]),
		);
	}, [controlled]);
	const current = (controlled ?? ownRequests)[0];
	useEffect(() => {
		if (controlled !== undefined || !current) return;
		const timer = window.setTimeout(
			() => setOwnRequests(q => q.filter(e => e.id !== current.id)),
			Math.max(0, current.expiresAt - Date.now()),
		);
		return () => window.clearTimeout(timer);
	}, [controlled, current]);
	if (!current) return null;
	return (
		<PairingRequestDialog
			key={current.id}
			onAnswered={id => (onAnswered ? onAnswered(id) : setOwnRequests(q => q.filter(e => e.id !== id)))}
			request={current}
		/>
	);
}
