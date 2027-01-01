import { BookOpenCheck, Undo2 } from "lucide-react";
import { useEffect, useState } from "react";
import type { SkillReviewReceipt } from "../../../shared/skills-hub";
import { useT } from "../../lib/i18n";
import { useSkillHub } from "../../lib/skills-hub";
import { useSkillLabels } from "../../locales/skills-hub";
import { useMessagesStore } from "../../stores/messages";
import { tabSessionPath, useTabsStore } from "../../stores/tabs";
import { Button, Switch } from "../common";
import { EventRow } from "./cards/EventRow";

/** Only the newest finished reply asks its host, without adding a message to the conversation. */
export function SkillReviewNote({ tabId }: { tabId: string }) {
	const tab = useTabsStore(s => s.tabs.find(tab => tab.id === tabId));
	const worked = useMessagesStore(s =>
		s.messages.findLast(
			m => m.role === "toolResult" || m.role === "bashExecution" || (m.role === "user" && !m.steering),
		),
	);
	if (!worked || worked.role === "user" || !tab || !window.omp?.bots?.learning) return null;
	const sessionPath = tabSessionPath(tab);
	// A viewer's local tab id need not be the host's. Wait for the shared identity before asking a paired host.
	if (tab.device && !sessionPath) return null;
	return <Review key={sessionPath} tabId={tabId} device={tab.device ?? null} sessionPath={sessionPath} />;
}

function Review({ tabId, device, sessionPath }: { tabId: string; device: string | null; sessionPath?: string }) {
	const t = useT();
	const labels = useSkillLabels();
	const hub = useSkillHub(device);
	const [receipt, setReceipt] = useState<SkillReviewReceipt | null>(null);
	const pinHub = useSkillHub(device, receipt?.cwd);
	const [pinPending, setPinPending] = useState(false);
	const [undo, setUndo] = useState<"idle" | "pending" | "failed">("idle");

	useEffect(() => {
		let active = true;
		let timer: ReturnType<typeof setTimeout> | undefined;
		async function read(attempt: number) {
			const result = await hub({ action: "reviewReceipt", tabId, sessionPath }).catch(() => undefined);
			if (!active) return;
			// Older hosts return null while saving. Only a live review gets a longer wait.
			if ((result === null && attempt === 0) || (result && "pending" in result)) {
				if (attempt < 15) timer = setTimeout(() => void read(attempt + 1), attempt === 0 ? 1000 : 2000);
				return;
			}
			if (
				result &&
				(result.action === "create" || result.action === "patch") &&
				typeof result.id === "string" &&
				typeof result.name === "string" &&
				typeof result.added === "string" &&
				result.added.trim()
			) {
				setReceipt(result);
			}
		}
		void read(0);
		return () => {
			active = false;
			clearTimeout(timer);
		};
	}, [hub, tabId, sessionPath]);

	if (!receipt) return null;
	const { action, id, name, added, scope, digest, bot, pinned } = receipt;
	function pin(next: boolean) {
		if (!scope || !digest || !receipt || pinPending) return;
		setPinPending(true);
		void pinHub({ action: "pin", scope, bot, name, digest, pinned: next }).then(
			() => {
				setReceipt({ ...receipt, pinned: next });
				setUndo("idle");
				setPinPending(false);
			},
			() => {
				setUndo("failed");
				setPinPending(false);
			},
		);
	}
	const summary = action === "create" ? t("settings.skills.createSuccess") : labels.updated;
	function restore() {
		if (pinPending || undo === "pending") return;
		setUndo("pending");
		void hub({ action: "undoReview", tabId, sessionPath, id }).then(
			() => setReceipt(null),
			() => setUndo("failed"),
		);
	}
	return (
		<>
			<EventRow
				action={
					<Button disabled={pinPending} loading={undo === "pending"} onClick={restore} size="sm" variant="ghost">
						<Undo2 aria-hidden className="size-(--sc-icon-sm)" />
						{t("input.paste.undo")}
					</Button>
				}
				badge="done"
				className="mt-1"
				data-skill-review={action}
				details={
					<>
						{scope && digest && typeof pinned === "boolean" && (
							<div className="flex items-center gap-2 text-sc-xs">
								<Switch
									size="sm"
									label={labels.pin}
									checked={pinned}
									onCheckedChange={pin}
									disabled={pinPending || undo === "pending"}
								/>
								{labels.pin}
							</div>
						)}
						{typeof receipt.reason === "string" && (
							<p className="text-sc-xs [overflow-wrap:anywhere]">{receipt.reason}</p>
						)}
						<pre className="whitespace-pre-wrap font-mono text-sc-xs [overflow-wrap:anywhere]">
							{added.trimEnd().replace(/^/gm, "+ ")}
						</pre>
					</>
				}
				disclosureKey={`skill-review:${id}`}
				icon={<BookOpenCheck aria-hidden />}
				label={`${summary} · ${name}`}
			>
				<span className="shrink-0">{summary}</span>
				<span className="font-medium text-(--sc-text)">{name}</span>
			</EventRow>
			{undo === "failed" && (
				<p className="text-sc-xs text-(--sc-danger)" role="alert">
					{t("settings.skills.toggleFailed")}
				</p>
			)}
		</>
	);
}
