/**
 * A message's time, adapted from Orca's `NativeChatMessageTimestamp.tsx` (MIT, see THIRD_PARTY_NOTICES.txt): today's
 * time, "Yesterday 17:50", or the date with the time (Momo's `formatClock`); its accessible name and tooltip are the
 * full date and time (named once, not also described), and it takes keyboard focus so the full date is reachable without a pointer.
 */
import { formatClock, formatClockFull } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useToday } from "../../../lib/now-tick";
import { Tooltip } from "../../common";

export function MessageTimestamp({
	value,
	repeats,
}: {
	value: number | string | undefined | null;
	/** The minute repeats the message before it (`data-clock-repeats`, read by the transcript). */
	repeats?: boolean;
}) {
	const t = useT();
	// Re-reads at midnight, so an idle transcript's "Yesterday" moves on with the day.
	useToday();
	const label = formatClock(value, time => t("chat.messageTime.yesterday", { time }));
	if (!label) return null;
	const full = formatClockFull(value);
	return (
		<Tooltip content={full} describe={false}>
			<time
				aria-label={full}
				className="focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-(--sc-focus-ring)"
				data-clock-repeats={repeats || undefined}
				dateTime={new Date(typeof value === "string" ? Date.parse(value) : (value as number)).toISOString()}
				tabIndex={0}
			>
				{label}
			</time>
		</Tooltip>
	);
}
