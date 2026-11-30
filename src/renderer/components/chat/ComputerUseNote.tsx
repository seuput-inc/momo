import { MousePointer2 } from "lucide-react";
import { parseComputerUseNotice } from "../../../../resources/gui-bridge/modes/computer-use-contracts";
import type { AgentMessage } from "../../../shared/rpc-types";
import { resultDetails } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { EventRow } from "./cards/EventRow";

/**
 * A session that wanted agent-desktop and fell back to the built-in computer use says so once, in its transcript
 * (bridge custom message `momo-computer-use`, resources/gui-bridge/modes/computer-use-contracts.ts): one small
 * muted event row that opens, by a click or a tap, to the reason (not installed, or the server did not start and its
 * whole error) and where to change the engine. Display only; the model never reads it.
 */
export function ComputerUseNote({ message }: { message: AgentMessage }) {
	const t = useT();
	const notice = parseComputerUseNotice(resultDetails(message));
	if (!notice) return null;
	const error = notice.error ?? "";
	const reason =
		notice.reason === "missing"
			? t("chat.computerUse.missing")
			: error
				? t("chat.computerUse.failed", { error })
				: t("chat.computerUse.failedBare");
	const line = t("chat.computerUse.fallback");
	return (
		<EventRow
			className="omp-computer-use-note ps-(--omp-editorial-inset) pe-(--omp-editorial-edge) py-1"
			data-computer-use-note={notice.reason}
			details={
				<>
					<p>{reason}</p>
					<p>{t("chat.computerUse.hint")}</p>
				</>
			}
			disclosureKey={`computer-use:${message.timestamp}`}
			icon={<MousePointer2 aria-hidden />}
			label={line}
			timestamp={message.timestamp}
		>
			<span>{line}</span>
		</EventRow>
	);
}
