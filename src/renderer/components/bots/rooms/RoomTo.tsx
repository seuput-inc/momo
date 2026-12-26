/**
 * Whom a bot's words are for, behind its name (`Ada → Rex`; owner, #1050): the bots' faces, the first by name and the
 * others as `+N`, which lists them all. One bot is its face and name, of many the first three show theirs, the everyone
 * address stands for all of its bots. The head stays one line however many there are and however long they are called:
 * only names give way (`HEAD_NAME`), never a face, the count or the time after them. A press on a name, also in the
 * list, puts it in the box.
 */
import { ArrowRight } from "lucide-react";
import { useContext } from "react";
import { useT } from "../../../lib/i18n";
import { LinkButton, MenuButton } from "../../common";
import { BotAvatar } from "../BotAvatar";
import { RoomMention } from "./room-marks";
import type { Recipients } from "./room-recipients";

/**
 * A name in a post's head, which may be cut: the names share the line evenly and none is wider than its words, so a
 * short one is whole beside a long one.
 */
export const HEAD_NAME = "min-w-0 max-w-max flex-2";

/** As many faces as stand in the line; `+N` counts the bots behind the first name. */
const FACES = 3;

export function RoomTo({ to: { everyone, bots } }: { to: Recipients }) {
	const t = useT();
	const put = useContext(RoomMention);
	if (bots.length === 0) return null;
	const all = bots.map(bot => bot.name).join(", ");
	const label = `${t("bots.groups.to")}: ${all}`;
	const name = everyone ?? bots[0].name;
	const faces = bots.flatMap(({ member }) => (member ? [member.bot ?? member] : [])).slice(0, FACES);
	return (
		<span
			aria-label={label}
			className={`${HEAD_NAME} flex items-baseline gap-1 whitespace-nowrap [--hit-gap-x:8px] [--hit-gap-y:8px]`}
			data-bot-room-to
			role="group"
			title={all}
		>
			<ArrowRight aria-hidden className="size-3 shrink-0 self-center text-(--sc-text-subtle)" />
			{faces.length > 0 && (
				<span className="-my-px flex shrink-0 -space-x-[3px] self-center">
					{faces.map(bot => (
						<BotAvatar
							bot={bot}
							className="rounded-full bg-(--sc-surface-canvas) ring-1 ring-(--sc-surface-canvas)" // surface-ok: the page around a face, which parts it from the one it lies on
							key={bot.id}
							size={16}
						/>
					))}
				</span>
			)}
			<LinkButton
				className="min-w-0 truncate font-semibold"
				onClick={() => put(name)}
				title={t("bots.groups.mentionOne", { name })}
				tone="inherit"
			>
				{name}
			</LinkButton>
			{everyone === undefined && bots.length > 1 && (
				<MenuButton
					className="h-auto! w-auto! border-0! font-medium tabular-nums"
					data-bot-room-to-rest
					icon={`+${bots.length - 1}`}
					items={bots.map(bot => ({ id: bot.id, label: bot.name, onSelect: () => put(bot.name) }))}
					label={label}
					size="inline"
				/>
			)}
		</span>
	);
}
