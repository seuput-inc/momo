/** The destination owner's read-only projection. Nothing here replays a chat, opens a file or answers a question. */
import { type ReactNode, useEffect, useState } from "react";
import { type BotsState, ITEM_STATUSES, type Room } from "../../../../shared/bots";
import { formatClock } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { type MarkdownMarks, MarkdownRenderer } from "../../../lib/markdown";
import { revealAndFocus } from "../../../lib/reveal-focus";
import { useBotsStore } from "../../../stores/bots";
import { AsyncSection, Badge, Button, Collapse, DisclosureButton, EmptyState, Modal, Select, Tabs } from "../../common";
import { failureText } from "../bot-kit";
import { statusName } from "../items/ItemStatusIcon";
import { readRoomArchive } from "./GroupTransfer";

type History = NonNullable<BotsState["roomArchive"]>;
type Board = History["boards"][number];

// Even a local-looking path belongs to a different computer. Retain the words without media or interactive fences.
const archiveMarks: MarkdownMarks = {
	key: "group-archive",
	components: {
		a: ({ children }) => <span>{children}</span>,
		img: ({ alt }) => <span>{alt}</span>,
		audio: () => null,
		video: () => null,
		p: ({ children }) => <p>{children}</p>,
		pre: ({ children }) => <pre className="whitespace-pre-wrap">{children}</pre>,
		code: ({ children }) => <code>{children}</code>,
	},
};

function Words({ text }: { text: unknown }) {
	return typeof text === "string" && text ? <MarkdownRenderer content={text} marks={archiveMarks} userText /> : null;
}

function Entries<T>({ values, draw }: { values: readonly T[]; draw: (value: T, index: number) => ReactNode }) {
	const t = useT();
	const [limit, setLimit] = useState(40);
	if (!values.length) return <EmptyState size="sm" title={t("bots.move.noEntries")} />;
	return (
		<div className="divide-y divide-(--sc-line)">
			{values.slice(0, limit).map((value, i) => (
				<div key={i} className="py-2">
					{draw(value, i)}
				</div>
			))}
			{values.length > limit && (
				<Button variant="ghost" onClick={event => revealAndFocus(event.currentTarget, () => setLimit(limit + 40))}>
					{t("inbox.history.more")}
				</Button>
			)}
		</div>
	);
}

function ArchiveItem({ item }: { item: Board["items"][number] }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const status = ITEM_STATUSES.find(value => value === item.status);
	const activity = item.events.filter(event => event.text || event.note || event.before || event.after);
	const links =
		"links" in item && Array.isArray(item.links)
			? item.links.flatMap(link => (typeof link?.title === "string" ? [link.title] : []))
			: [];
	const handoff = "handoff" in item ? item.handoff : null;
	return (
		<>
			<DisclosureButton open={open} onToggle={() => setOpen(!open)}>
				<span className="text-(--sc-text-muted)">#{item.number}</span>
				<span className="min-w-0 flex-1 font-medium">{item.title}</span>
				{status && <Badge size="xs">{statusName(status, t)}</Badge>}
			</DisclosureButton>
			<Collapse open={open}>
				<div className="space-y-2 pt-2 text-(--sc-text-secondary)">
					{handoff === "paused" ? (
						<Badge>{t("bots.move.handoffPaused")}</Badge>
					) : (
						(handoff === "askAgain" || handoff === "reviewWait" || handoff === "newAssignment") && (
							<Badge>{t(`bots.move.${handoff}`)}</Badge>
						)
					)}
					<Words text={item.description} />
					{item.doneMeans && (
						<div>
							{t("bots.items.field.doneMeans")}
							<Words text={item.doneMeans} />
						</div>
					)}
					{"question" in item && <Words text={item.question} />}
					{"wait" in item && <Words text={item.wait} />}
					{links.length > 0 && (
						<p>
							{t("bots.move.linkTitles")} · {links.join(" · ")}
						</p>
					)}
					{activity.length > 0 && (
						<Entries
							values={activity}
							draw={event => (
								<>
									<Words text={event.text} />
									<Words text={event.note} />
									<Words text={event.before} />
									<Words text={event.after} />
								</>
							)}
						/>
					)}
				</div>
			</Collapse>
		</>
	);
}

function ArchiveChat({ chat, index }: { chat: Board["chats"][number]; index: number }) {
	const [open, setOpen] = useState(false);
	const t = useT();
	return (
		<>
			<DisclosureButton open={open} onToggle={() => setOpen(!open)}>
				{t(
					chat.kind === "home"
						? "bots.move.home"
						: chat.kind === "room"
							? "bots.move.room"
							: "bots.move.otherChat",
				)}{" "}
				· {index + 1}
				<Badge size="xs">{chat.messages.length}</Badge>
			</DisclosureButton>
			<Collapse open={open}>
				<Entries
					values={chat.messages}
					draw={message => (
						<>
							<span className="text-sc-xs font-medium text-(--sc-text-muted)">
								{t(`bots.move.${message.role}`)} {formatClock(message.at)}
							</span>
							<Words text={message.text} />
						</>
					)}
				/>
			</Collapse>
		</>
	);
}

function ArchiveContents({ archive }: { archive: History }) {
	const t = useT();
	const { boards, questions } = archive;
	const bots = useBotsStore(s => s.state.bots);
	const name = (id: string, device?: string) =>
		[bots.find(bot => bot.id === id && bot.device === device)?.name, id].filter(Boolean).join(" · ");
	const [tab, setTab] = useState(boards.length ? "boards" : "questions");
	const [index, select] = useState(0);
	const board = boards[index];
	return (
		<div className="space-y-3 text-sc-sm [overflow-wrap:anywhere]">
			<p className="text-(--sc-text-muted)">{t("bots.move.archiveAbout", { device: archive.source })}</p>
			<Tabs
				compact
				activeId={tab}
				onChange={setTab}
				ariaLabel={t("bots.move.archive")}
				tabs={[
					{ id: "boards", label: t("bots.move.boards"), disabled: !board },
					{ id: "chats", label: t("bots.move.chats"), disabled: !board },
					{ id: "questions", label: t("bots.move.questions"), badge: questions.length },
				]}
			/>
			{tab === "questions" ? (
				<Entries
					values={questions}
					draw={question => (
						<>
							<p className="font-medium">{typeof question.title === "string" && question.title}</p>
							{typeof question.sourceBot === "string" && (
								<p className="text-sc-xs text-(--sc-text-muted)">{name(question.sourceBot, archive.source)}</p>
							)}
							<Words text={question.question} />
							{typeof question.answer === "string" && question.answer && (
								<div className="mt-2 text-(--sc-text-secondary)">
									{t("bots.move.answer")}
									<Words text={question.answer} />
								</div>
							)}
						</>
					)}
				/>
			) : (
				board && (
					<>
						<Select
							label={t("bots.move.archivePair")}
							controlSize="sm"
							value={index}
							onChange={event => select(Number(event.target.value))}
							options={boards.map((row, i) => ({
								value: String(i),
								label: `${name(row.sourceBot, archive.source)} → ${name(row.targetBot)}${row.paused ? ` · ${t("bots.row.paused")}` : ""}`,
							}))}
						/>
						{tab === "boards" ? (
							<Entries
								key={`items:${index}`}
								values={board.items.filter(item => item.status !== "canceled")}
								draw={item => <ArchiveItem item={item} />}
							/>
						) : (
							<Entries
								key={`chats:${index}`}
								values={board.chats}
								draw={(chat, i) => <ArchiveChat chat={chat} index={i} />}
							/>
						)}
					</>
				)
			)}
		</div>
	);
}

function ArchiveBody({ room, onRetry }: { room: Room; onRetry: () => void }) {
	const t = useT();
	const [data, setData] = useState<History | null>();
	const [error, setError] = useState<string | null>(null);

	const { id, device } = room;
	useEffect(() => {
		let alive = true;
		void readRoomArchive({ id, device }).then(
			result => {
				if (alive) setData(result);
			},
			cause => {
				if (alive) setError(failureText(cause) || t("bots.move.archiveFailed"));
			},
		);
		return () => {
			alive = false;
		};
	}, [id, device, t]);
	return (
		<AsyncSection
			loading={!error && data === undefined}
			error={error}
			errorTitle={t("bots.move.archiveFailed")}
			onRetry={onRetry}
			empty={!data || (!data.boards.length && !data.questions.length)}
			emptyLabel={t("bots.move.noArchive")}
		>
			{data && <ArchiveContents archive={data} />}
		</AsyncSection>
	);
}

export function GroupArchive({ room, onBack, onClose }: { room: Room; onBack: () => void; onClose: () => void }) {
	const t = useT();
	const [attempt, retry] = useState(0);
	return (
		<Modal
			open
			title={t("bots.move.archive")}
			onClose={onClose}
			footer={
				<Button variant="ghost" onClick={onBack}>
					{t("bots.move.back")}
				</Button>
			}
		>
			<p className="mb-2 text-sc-sm font-medium [overflow-wrap:anywhere]">
				{room.name} · {room.id}
			</p>
			<ArchiveBody key={`${room.id}:${attempt}`} room={room} onRetry={() => retry(n => n + 1)} />
		</Modal>
	);
}
