/**
 * Settings › Updates & about › Advanced › "Test a local build": a developer picks a Momo package they built (the DMG
 * on macOS, the setup on Windows); main copies and checks it (Momo, this OS and CPU, not the running version, data
 * this computer can open: `local-build-core.ts`) and says why it refuses one. A checked build is staged as the update
 * this computer installs; "Restart & install" then switches with the updater's start check, which puts the previous
 * build back when the new one does not start. This computer's window only: never a paired page or a paired host.
 */

import { FlaskConical, FolderOpen, RotateCcw, X } from "lucide-react";
import { useEffect, useState } from "react";
import type { LocalBuildRefusal, LocalBuildRequest, LocalBuildState } from "../../../shared/ipc-types";
import { useT } from "../../lib/i18n";
import { toastError } from "../../stores/toast";
import { runUpdaterAction, useUpdaterStore } from "../../stores/updater";
import { Badge, Button } from "../common";
import { SettingsRow } from "./SettingsLayout";

const REFUSAL_KEY: Record<LocalBuildRefusal, string> = {
	path: "updates.localBuild.refused.path",
	malformed: "updates.localBuild.refused.malformed",
	identity: "updates.localBuild.refused.identity",
	platform: "updates.localBuild.refused.platform",
	arch: "updates.localBuild.refused.arch",
	system: "updates.localBuild.refused.system",
	"same-version": "updates.localBuild.refused.sameVersion",
	"data-format": "updates.localBuild.refused.dataFormat",
	busy: "updates.localBuild.refused.busy",
	unsupported: "updates.localBuild.refused.unsupported",
};

export function LocalBuildRow() {
	const t = useT();
	const status = useUpdaterStore(state => state.status);
	const [local, setLocal] = useState<LocalBuildState>({ state: "none" });
	const [busy, setBusy] = useState(false);
	const installing = status.state === "downloaded" && status.installing === true;

	const ask = async (request: LocalBuildRequest) => {
		setBusy(true);
		try {
			const next = await window.omp.updater.localBuild(request);
			if (next) setLocal(next);
		} catch (error) {
			toastError({ title: t("updates.localBuild.failed"), error });
		} finally {
			setBusy(false);
		}
	};

	useEffect(() => {
		window.omp.updater.localBuild({ action: "state" }).then(
			next => {
				if (next) setLocal(next);
			},
			() => undefined,
		);
	}, []);

	const pick = async () => {
		const mac = navigator.platform.startsWith("Mac");
		const extensions = mac ? ["dmg"] : ["exe"];
		try {
			const paths = await window.omp.system.showOpenDialog(
				[{ name: t("updates.localBuild.fileType"), extensions }],
				{
					title: t("updates.localBuild.pickTitle"),
				},
			);
			const path = paths?.[0];
			if (path) await ask({ action: "inspect", path });
		} catch (error) {
			toastError({ title: t("updates.localBuild.failed"), error });
		}
	};

	const candidate = local.state === "ready" || local.state === "staged" ? local.candidate : undefined;
	const control =
		local.state === "staged" ? (
			<div className="flex items-center gap-2">
				<Button
					disabled={installing}
					icon={<RotateCcw />}
					onClick={() => runUpdaterAction("apply")}
					size="sm"
					variant="primary"
				>
					{t("updater.restart")}
				</Button>
				<Button disabled={busy || installing} icon={<X />} onClick={() => void ask({ action: "cancel" })} size="sm">
					{t("common.cancel")}
				</Button>
			</div>
		) : local.state === "ready" ? (
			<div className="flex items-center gap-2">
				<Button
					disabled={busy}
					loading={busy}
					onClick={() => void ask({ action: "switch" })}
					size="sm"
					variant="primary"
				>
					{t("updates.localBuild.switch")}
				</Button>
				<Button disabled={busy} icon={<X />} onClick={() => void ask({ action: "cancel" })} size="sm">
					{t("common.cancel")}
				</Button>
			</div>
		) : (
			<Button
				disabled={busy || installing}
				icon={<FolderOpen />}
				loading={busy}
				onClick={() => void pick()}
				size="sm"
			>
				{t("updates.localBuild.pick")}
			</Button>
		);

	return (
		<SettingsRow
			control={control}
			description={t("updates.localBuild.desc")}
			footer={
				<div
					className="mt-1 text-sc-xs break-words break-keep text-(--sc-text-muted)"
					data-local-build={local.state}
				>
					{candidate && (
						<p>
							<Badge variant={local.state === "staged" ? "success" : "muted"}>
								{t(local.state === "staged" ? "updates.localBuild.staged" : "updates.localBuild.ready")}
							</Badge>{" "}
							<span className="font-mono text-(--sc-text)">{candidate.version}</span> · {candidate.arch} ·{" "}
							{candidate.file}
						</p>
					)}
					{local.state === "staged" && <p className="mt-1">{t("updates.localBuild.rollbackNote")}</p>}
					{local.state === "refused" && (
						<p className="mt-1 text-(--sc-danger)" data-local-build-refused={local.reason}>
							{t(REFUSAL_KEY[local.reason])}
							{local.detail && <span className="block text-(--sc-text-muted)">{local.detail}</span>}
						</p>
					)}
					{local.state === "none" && local.last && (
						<p className="mt-1" data-local-build-last={local.last.result}>
							{t(
								local.last.result === "started"
									? "updates.localBuild.lastStarted"
									: "updates.localBuild.lastRolledBack",
								{ version: local.last.version },
							)}
						</p>
					)}
				</div>
			}
			icon={<FlaskConical />}
			id="setting-local-build"
			label={t("updates.localBuild.label")}
		/>
	);
}
