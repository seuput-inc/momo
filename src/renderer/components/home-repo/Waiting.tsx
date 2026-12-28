import { useHomeWords } from "../../locales/home-repo";
import { Button, EmptyState, InlineNotice } from "../common";
import { errorText } from "./home-actions";
import { Rows } from "./Rows";
import type { HomeReading } from "./use-home-read";

/** The states a read goes through before it has rows. */
export function Waiting({
	reading,
	empty,
	rows = 5,
}: {
	reading: HomeReading<unknown>;
	empty: string | null;
	rows?: number;
}) {
	const words = useHomeWords();
	if (reading.error !== null)
		return (
			<InlineNotice
				action={
					<Button onClick={reading.retry} size="sm">
						{words.retry}
					</Button>
				}
				title={errorText(words, reading.error, words.readFailed)}
				tone="warning"
			/>
		);
	if (reading.data === null) return <Rows count={rows} />;
	return empty === null ? null : <EmptyState size="sm" title={empty} />;
}
