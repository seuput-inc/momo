/**
 * Dedicated cards for custom/extension message types (TUI parity:
 * packages/coding-agent/src/modes/components/chat-transcript-builder.ts
 * `#appendCustomMessage` + modes/utils/transcript-render-helpers.ts).
 *
 * The TUI renders each of these customTypes as a purpose-built transcript
 * block; the GUI used to flatten them to a bare label. Each card here reads
 * the message `details`/content through the shared unwrappers
 * (`resultDetails`/`resultText`) so live and persisted payloads render alike.
 * `display: false` filtering stays in MessageBubble (same as the TUI).
 */
import { AlertTriangle, ArrowRightLeft, Lightbulb, MessagesSquare, XCircle, Zap } from "lucide-react";
import { createContext, type ReactNode, useContext, useState } from "react";
import type { AgentMessage } from "../../../shared/rpc-types";
import { cx, formatAgo, formatClock, resultDetails, resultText } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import { revealAndFocus } from "../../lib/reveal-focus";
import { asArray, asNumber } from "../../lib/wire-value";
import { Badge, Card, DisclosureButton, LinkButton, Tooltip } from "../common";
import {
	asFileDiagnostics,
	DiagnosticsList,
	diagnosticsCount,
	type FileDiagnostics,
} from "../tools/renderers/Diagnostics";
import { DividerRow } from "./cards/DividerRow";
import { CompletionCard } from "./custom-message-completion";
import { advisorSeverityLabel } from "./custom-message-meta";
import { advisorVariant, customPromptBody, HEADER_ICON_CLASS, str } from "./custom-message-notes";

export { advisorSeverityLabel, CARD_TYPES, isCustomMessageCardType } from "./custom-message-meta";

export { MailNote, MemoryRecallNote, RecapCard, workNoteSummary } from "./custom-message-notes";

const EmbeddedCard = createContext(false);

export function CustomMessageCard({ message, inProcess = false }: { message: AgentMessage; inProcess?: boolean }) {
	return (
		<EmbeddedCard.Provider value={inProcess}>
			<CustomMessageBody message={message} inProcess={inProcess} />
		</EmbeddedCard.Provider>
	);
}

function CustomMessageBody({ message, inProcess }: { message: AgentMessage; inProcess: boolean }) {
	switch (message.customType) {
		case "advisor":
			return <AdvisorCard message={message} />;
		case "lsp-late-diagnostic":
			return <LateDiagnosticsCard message={message} />;
		case "skill-prompt":
			return <SkillCard message={message} />;
		case "collab-prompt":
			return <CollabCard message={message} />;
		case "irc:incoming":
		case "irc:autoreply":
		case "irc:relay":
			return <IrcCard message={message} />;
		case "handoff":
			return <HandoffCard message={message} />;
		default:
			return <CompletionCard inProcess={inProcess} message={message} />;
	}
}

// ---------------------------------------------------------------------------
// Shared chrome
// ---------------------------------------------------------------------------

/** Card header: a neutral sentence-case label like the context cards'; color stays on state marks. */
const HEADER_CLASS = "mb-2 flex min-w-0 items-center gap-1.5 text-sc-sm font-medium text-(--sc-text-muted)";
const HEADER_META_CLASS = "min-w-0 truncate font-normal text-(--sc-text-subtle)";

/** Colorless hairline card, the same frame as the context and execution cards (MessageBubble). */
function CardFrame({ children }: { children: ReactNode }) {
	const embedded = useContext(EmbeddedCard);
	if (embedded) return <div className="omp-work-notes-body">{children}</div>;
	return (
		<div className="omp-custom-turn omp-fade-up ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-3">
			<Card className="omp-transcript-content min-w-0 px-3.5 py-3" padding="none" radius="lg">
				{children}
			</Card>
		</div>
	);
}

// ---------------------------------------------------------------------------
// advisor — batch of advisor notes injected into the session
// ---------------------------------------------------------------------------

interface AdvisorNote {
	note: string;
	severity?: string;
	advisor?: string;
}

const COLLAPSED_NOTES = 3;

function AdvisorCard({ message }: { message: AgentMessage }) {
	const t = useT();
	const [expanded, setExpanded] = useState(false);
	const details = resultDetails(message);
	const notesValue = details?.notes;
	const notes: AdvisorNote[] = (Array.isArray(notesValue) ? notesValue : [])
		.filter((entry): entry is Record<string, unknown> => typeof entry === "object" && entry !== null)
		.map(entry => ({ note: str(entry.note) ?? "", severity: str(entry.severity), advisor: str(entry.advisor) }))
		.filter(entry => entry.note);

	const blockers = notes.filter(note => note.severity === "blocker").length;
	const shown = expanded ? notes : notes.slice(0, COLLAPSED_NOTES);
	const hidden = notes.length - shown.length;

	return (
		<CardFrame>
			<div className={HEADER_CLASS}>
				<Lightbulb aria-hidden className={HEADER_ICON_CLASS} />
				<span className="shrink-0">{t("chat.custom.advisor")}</span>
				<span className={HEADER_META_CLASS}>
					· {t("chat.custom.advisorNotes", { count: notes.length })}
					{blockers > 0 && (
						<span className="text-(--sc-danger)"> · {t("chat.custom.blockers", { count: blockers })}</span>
					)}
				</span>
			</div>
			<div className="space-y-2">
				{shown.map((note, i) => (
					<div key={i} className="flex items-start gap-2">
						{note.severity && (
							<Badge variant={advisorVariant(note.severity)} className="mt-0.5">
								{advisorSeverityLabel(note.severity, t)}
							</Badge>
						)}
						<div className="min-w-0 flex-1 text-sc-md text-(--sc-text)">
							{note.advisor && note.advisor !== "default" && (
								<span className="me-1.5 font-mono text-sc-xs text-(--sc-text-muted)">[{note.advisor}]</span>
							)}
							<MarkdownRenderer content={note.note} />
						</div>
					</div>
				))}
				{hidden > 0 && (
					<LinkButton
						className="block text-sc-sm font-medium"
						onClick={event => revealAndFocus(event.currentTarget, () => setExpanded(true))}
						tone="muted"
					>
						{t("chat.custom.moreNotes", { count: hidden })}
					</LinkButton>
				)}
			</div>
		</CardFrame>
	);
}

// ---------------------------------------------------------------------------
// lsp-late-diagnostic — diagnostics that arrived after edit/write returned
// ---------------------------------------------------------------------------

function LateDiagnosticsCard({ message }: { message: AgentMessage }) {
	const t = useT();
	const files = asArray(resultDetails(message)?.files)
		.map(file => asFileDiagnostics(file))
		.filter((file): file is FileDiagnostics => file !== undefined);
	const errored = files.some(file => file.errored);
	const summary = files
		.map(file => file.summary)
		.filter(Boolean)
		.join(", ");
	// TUI renders nothing when no diagnostics survived; keep that.
	if (diagnosticsCount(files) === 0) return null;
	return (
		<CardFrame>
			<div className={HEADER_CLASS}>
				{errored ? (
					<XCircle aria-hidden className={cx(HEADER_ICON_CLASS, "text-(--sc-danger)")} />
				) : (
					<AlertTriangle aria-hidden className={cx(HEADER_ICON_CLASS, "text-(--sc-warning)")} />
				)}
				<span className="shrink-0">{t("chat.custom.lateDiagnostics")}</span>
				{summary && <span className={HEADER_META_CLASS}>({summary})</span>}
			</div>
			<DiagnosticsList files={files} showPaths />
		</CardFrame>
	);
}

// ---------------------------------------------------------------------------
// skill-prompt — a skill invocation rendered as a distinct card
// ---------------------------------------------------------------------------

function SkillCard({ message }: { message: AgentMessage }) {
	const t = useT();
	const embedded = useContext(EmbeddedCard);
	const [open, setOpen] = useState(embedded);
	const details = resultDetails(message);
	const name = str(details?.name);
	// Collapse args to one line: a stray newline/tab would split the header.
	const args = str(details?.args)?.replace(/\s+/g, " ");
	const path = str(details?.path);
	const lineCount = asNumber(details?.lineCount);
	const text = customPromptBody(message);

	const head = (
		<>
			<Zap aria-hidden className={HEADER_ICON_CLASS} />
			<span className="shrink-0">{t("chat.custom.skill")}</span>
			{name && <span className="shrink-0 font-medium text-(--sc-text)">{name}</span>}
			{args && <span className="min-w-0 flex-1 truncate font-mono text-sc-xs text-(--sc-text-subtle)">{args}</span>}
		</>
	);
	const headClass = "flex w-full min-w-0 items-center gap-1.5 text-left text-sc-sm font-medium text-(--sc-text-muted)";

	return (
		<CardFrame>
			{text ? (
				<DisclosureButton
					chevron="end"
					chevronClassName="ms-auto size-(--sc-icon-sm) text-(--sc-text-subtle)"
					className={cx(
						headClass,
						"-mx-1.5 -my-0.5 w-[calc(100%+0.75rem)] rounded-(--sc-radius-sm) px-1.5 py-0.5 transition-colors duration-(--sc-duration-instant) hover:bg-(--sc-hover) hover:text-(--sc-text-secondary)",
					)}
					onToggle={() => setOpen(v => !v)}
					open={open}
				>
					{head}
				</DisclosureButton>
			) : (
				<div className={headClass}>{head}</div>
			)}
			{(path || lineCount != null) && (
				<div className="mt-1 flex min-w-0 items-center gap-1.5 font-mono text-sc-xs text-(--sc-text-subtle)">
					{path && <span className="min-w-0 truncate text-(--sc-text-muted)">{path}</span>}
					{path && lineCount != null && <span aria-hidden>·</span>}
					{lineCount != null && (
						<span className="shrink-0">{t("chat.custom.skillLines", { count: lineCount })}</span>
					)}
				</div>
			)}
			{open && text && (
				<div className="omp-fade-in mt-2 border-t border-(--sc-line) pt-2">
					<div className="mb-1 text-sc-xs font-medium text-(--sc-text-muted)">{t("chat.custom.prompt")}</div>
					<MarkdownRenderer content={text} />
				</div>
			)}
		</CardFrame>
	);
}

// ---------------------------------------------------------------------------
// collab-prompt — guest prompt shown on every participant's transcript
// ---------------------------------------------------------------------------

function CollabCard({ message }: { message: AgentMessage }) {
	const embedded = useContext(EmbeddedCard);
	const from = str(resultDetails(message)?.from) ?? "guest";
	const text = customPromptBody(message);
	return (
		<div
			className={
				embedded ? "omp-work-notes-body" : "omp-fade-up ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-3"
			}
		>
			<div
				className={
					embedded
						? ""
						: "omp-transcript-content rounded-(--sc-radius-xl) border border-[var(--sc-user-msg-border)] bg-[var(--sc-user-msg-bg)] px-3.5 py-3 shadow-[var(--sc-shadow-sm)]"
				}
			>
				<div
					className={cx(
						"mb-1.5 text-omp-md font-bold",
						embedded ? "text-(--sc-text-muted)" : "text-[var(--sc-accent)]",
					)}
				>
					«{from}» ›
				</div>
				{text && <MarkdownRenderer content={text} userText />}
			</div>
		</div>
	);
}

// ---------------------------------------------------------------------------
// irc:incoming / irc:autoreply / irc:relay — live IRC traffic cards
// ---------------------------------------------------------------------------

function IrcCard({ message }: { message: AgentMessage }) {
	const t = useT();
	const embedded = useContext(EmbeddedCard);
	const details = resultDetails(message);
	const kind =
		message.customType === "irc:incoming"
			? "incoming"
			: message.customType === "irc:autoreply"
				? "autoreply"
				: "relay";
	const from = str(details?.from) ?? "?";
	const to = str(details?.to) ?? "?";
	const body = customPromptBody(message);
	const title = kind === "incoming" ? `IRC ← ${from}` : kind === "autoreply" ? `IRC → ${to}` : `IRC ${from} → ${to}`;
	// Relative age ("8m ago"), the absolute time on hover; timestamp arrives as epoch ms or ISO.
	const age = formatAgo(message.timestamp);

	return (
		<CardFrame>
			<div className="mb-1.5 flex min-w-0 items-center gap-1.5 text-sc-sm font-medium text-(--sc-text-secondary)">
				<MessagesSquare aria-hidden className={HEADER_ICON_CLASS} />
				<span className="min-w-0 truncate">{title}</span>
				{kind === "autoreply" && <Badge variant="muted">{t("chat.custom.ircAuto")}</Badge>}
				{str(details?.replyTo) && <Badge variant="muted">{t("chat.custom.ircReply")}</Badge>}
				{/* Inside a work note the note's own line already carries the time. */}
				{age && !embedded && (
					<Tooltip content={formatClock(message.timestamp)}>
						<time
							className="ml-auto shrink-0 font-mono text-omp-xs font-normal text-[var(--sc-text-subtle)]"
							tabIndex={0}
						>
							{age}
						</time>
					</Tooltip>
				)}
			</div>
			{body && <MarkdownRenderer content={body} />}
		</CardFrame>
	);
}

// ---------------------------------------------------------------------------
// handoff — handoff context extracted from <handoff-context> tags
// ---------------------------------------------------------------------------

/** Pull the `<handoff-context>` document out of the raw message content. */
function extractHandoffDocument(text: string): string {
	const openTag = "<handoff-context>";
	const closeTag = "</handoff-context>";
	const openIndex = text.indexOf(openTag);
	if (openIndex === -1) return text.trim();
	const start = openIndex + openTag.length;
	const closeIndex = text.indexOf(closeTag, start);
	return (closeIndex === -1 ? text.slice(start) : text.slice(start, closeIndex)).trim();
}

function HandoffCard({ message }: { message: AgentMessage }) {
	const t = useT();
	const embedded = useContext(EmbeddedCard);
	const doc = extractHandoffDocument(resultText(message.content));
	if (embedded) {
		return (
			<CardFrame>
				<div className={HEADER_CLASS}>
					<ArrowRightLeft aria-hidden className={HEADER_ICON_CLASS} />
					<span>{t("chat.custom.handoff")}</span>
				</div>
				<MarkdownRenderer content={doc || t("chat.custom.handoffEmpty")} />
			</CardFrame>
		);
	}
	return (
		<div className="omp-custom-turn omp-fade-up ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-3">
			<div className="omp-transcript-content flex min-w-0 flex-col gap-2">
				<DividerRow icon={<ArrowRightLeft className="size-(--sc-icon-sm)" />} label={t("chat.custom.handoff")} />
				<Card className="omp-context-detail min-w-0 px-3 py-2" padding="none" radius="lg">
					<MarkdownRenderer content={doc || t("chat.custom.handoffEmpty")} />
				</Card>
			</div>
		</div>
	);
}
