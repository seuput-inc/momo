/**
 * A message's time as the transcript shows it: today's time, "Yesterday 3:53 PM", a date with the time, the year once
 * it differs; the full date and time for its accessible name and tooltip. From Orca's native-chat-message-time.ts
 * (src/shared/native-chat/transcript/messages/, MIT, see THIRD_PARTY_NOTICES.txt), names made neutral.
 */
const timeFormat: Intl.DateTimeFormatOptions = {
	hour: "numeric",
	minute: "2-digit",
};

function createMessageTimeFormatter(locale: string | undefined, timeZone: string) {
	const time = new Intl.DateTimeFormat(locale, { ...timeFormat, timeZone });
	const dateOptions: Intl.DateTimeFormatOptions = {
		...timeFormat,
		timeZone,
		month: "short",
		day: "numeric",
	};
	const dateTime = new Intl.DateTimeFormat(locale, dateOptions);
	const dateTimeWithYear = new Intl.DateTimeFormat(locale, { ...dateOptions, year: "numeric" });
	const full = new Intl.DateTimeFormat(locale, { dateStyle: "full", timeStyle: "long", timeZone });
	const day = new Intl.DateTimeFormat(locale, { timeZone, month: "short", day: "numeric" });
	const dayWithYear = new Intl.DateTimeFormat(locale, {
		timeZone,
		year: "numeric",
		month: "short",
		day: "numeric",
	});

	return {
		/** `yesterday` wraps the time in the UI language's "Yesterday {{time}}"; without it, yesterday shows its date. */
		format(date: Date, now = new Date(), yesterday?: (time: string) => string): string {
			if (date.toDateString() === now.toDateString()) {
				return time.format(date);
			}
			if (yesterday) {
				const dayBefore = new Date(now);
				dayBefore.setDate(now.getDate() - 1);
				if (date.toDateString() === dayBefore.toDateString()) {
					return yesterday(time.format(date));
				}
			}
			return date.getFullYear() === now.getFullYear() ? dateTime.format(date) : dateTimeWithYear.format(date);
		},
		/** For a narrow column: today's time, else only the day. */
		formatCompact(date: Date, now = new Date()): string {
			if (date.toDateString() === now.toDateString()) {
				return time.format(date);
			}
			return date.getFullYear() === now.getFullYear() ? day.format(date) : dayWithYear.format(date);
		},
		formatFull(date: Date): string {
			return full.format(date);
		},
	};
}

type MessageDay = { date: Date; timeZone: string };

let daySnapshot: MessageDay | null = null;
let checkedAt: number | null = null;

export function getMessageDay(now: number): MessageDay {
	if (daySnapshot && checkedAt === now) {
		return daySnapshot;
	}
	const date = new Date(now);
	const timeZone = new Intl.DateTimeFormat().resolvedOptions().timeZone;
	checkedAt = now;
	if (!daySnapshot || daySnapshot.date.toDateString() !== date.toDateString() || daySnapshot.timeZone !== timeZone) {
		daySnapshot = { date, timeZone };
	}
	return daySnapshot;
}

let cached: {
	locale: string | undefined;
	timeZone: string;
	formatter: ReturnType<typeof createMessageTimeFormatter>;
} | null = null;

export function getMessageTimeFormatter(locale?: string, { timeZone } = getMessageDay(Date.now())) {
	if (!cached || cached.locale !== locale || cached.timeZone !== timeZone) {
		cached = {
			locale,
			timeZone,
			formatter: createMessageTimeFormatter(locale, timeZone),
		};
	}
	return cached.formatter;
}
