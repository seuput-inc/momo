import type { AgentMessage } from "../../../shared/rpc-types";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import { CompletionCard } from "./custom-message-completion";
import { needsCustomMessageCard } from "./custom-message-meta";
import { customPromptBody, workNoteLabel, workNoteSummary } from "./custom-message-notes";
import { customMessageCard } from "./transcript-chunks";
import { useViewChunk } from "./view-chunk";

export const preloadCustomMessageCard = customMessageCard.preload;

/** Collapse mounts this only when the note opens. Its preview stays visible as the card loads. */
export function CustomMessageCard({ message, inProcess }: { message: AgentMessage; inProcess?: boolean }) {
	const needsDetail = needsCustomMessageCard(message.customType);
	const Card = useViewChunk(customMessageCard, needsDetail);
	if (!needsDetail) return <CompletionCard message={message} inProcess={inProcess} />;
	if (Card) return <Card message={message} inProcess={inProcess} />;
	return <CardPreview message={message} inProcess={inProcess} />;
}

function CardPreview({ message, inProcess }: { message: AgentMessage; inProcess?: boolean }) {
	const t = useT();
	const type = message.customType;
	const body = inProcess && customPromptBody(message);
	return (
		<div
			className={
				inProcess
					? "omp-work-notes-body"
					: "omp-custom-turn ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-2"
			}
		>
			<div className="min-h-8 text-sc-sm text-(--sc-text-secondary)">
				{body ? (
					<MarkdownRenderer content={body} userText={type === "collab-prompt"} />
				) : (
					(workNoteSummary(message).source ?? workNoteLabel(type, t))
				)}
			</div>
		</div>
	);
}
