import { CheckCircle2, XCircle } from "lucide-react";
import { ciTarget, parseCiResult } from "../../../../resources/gui-bridge/modes/ci-watch-contracts";
import type { AgentMessage } from "../../../shared/rpc-types";
import { resultDetails } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isExternalWebUrl, openExternal } from "../../lib/open-external";
import { useWorkspaceAccess } from "../../stores/session-runtime-context";
import { LinkButton } from "../common/LinkButton";
import { EventRow } from "./cards/EventRow";

/**
 * The CI result of a commit this session pushed (bridge custom message `momo-ci`,
 * resources/gui-bridge/modes/ci-watch-contracts.ts): one muted line between turns, with the run to open. The model
 * reads the message's own text with the next turn.
 */
export function CiNote({ message }: { message: AgentMessage }) {
	const t = useT();
	const workspace = useWorkspaceAccess();
	const result = parseCiResult(resultDetails(message));
	if (!result) return null;
	const passed = result.outcome === "success";
	const Icon = passed ? CheckCircle2 : XCircle;
	const failed = !passed && result.failed.length > 0 ? ` · ${result.failed.join(", ")}` : "";
	const { url } = result;
	return (
		<EventRow
			action={
				url && (workspace || isExternalWebUrl(url)) ? (
					<LinkButton onClick={() => openExternal(url)} tone="muted">
						{t("chat.ci.openRun")}
					</LinkButton>
				) : undefined
			}
			badge={passed ? "done" : "failed"}
			className="omp-ci-note ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-1"
			data-ci-note={result.outcome}
			icon={<Icon aria-hidden className={passed ? "text-(--sc-success)" : "text-(--sc-danger)"} />}
			timestamp={message.timestamp}
		>
			<span>{t(passed ? "chat.ci.passed" : "chat.ci.failed")}</span>
			<span>· {ciTarget(result)}</span>
			{failed ? <span title={failed.slice(3)}>{failed}</span> : null}
		</EventRow>
	);
}
