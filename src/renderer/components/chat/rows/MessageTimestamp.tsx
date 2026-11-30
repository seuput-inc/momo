/**
 * A message's time, adapted from Orca's `NativeChatMessageTimestamp.tsx` (MIT, see THIRD_PARTY_NOTICES.txt): today's
 * time, "Yesterday 3:53 PM", or the date with the time; its accessible name and tooltip are the full date and time.
 */
import { getMessageTimeFormatter } from "../../../../shared/chat/message-time";
import { uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Tooltip } from "../../common";

const toDate = (value: number | string | undefined | null): Date | null => {
	if (value == null || value === "") return null;
	const date = new Date(typeof value === "number" ? value : Date.parse(value));
	return Number.isNaN(date.getTime()) ? null : date;
};

export function MessageTimestamp({
	value,
	repeats,
}: {
	value: number | string | undefined | null;
	/** The minute repeats the message before it (`data-clock-repeats`, read by the transcript). */
	repeats?: boolean;
}) {
	const t = useT();
	const date = toDate(value);
	if (!date) return null;
	const formatter = getMessageTimeFormatter(uiLocale());
	const full = formatter.formatFull(date);
	return (
		<Tooltip content={full}>
			<time
				aria-label={full}
				className="focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-(--sc-focus-ring)"
				data-clock-repeats={repeats || undefined}
				dateTime={date.toISOString()}
				tabIndex={0}
			>
				{formatter.format(date, new Date(), time => t("chat.messageTime.yesterday", { time }))}
			</time>
		</Tooltip>
	);
}
