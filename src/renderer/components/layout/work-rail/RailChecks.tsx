import { type Dispatch, memo, type SetStateAction, useLayoutEffect } from "react";
import type { LastCheck } from "../work-board/session-board";
import { useRecentChecks } from "../work-board/use-turn-check";

export type RailCheck = Pick<LastCheck, "state">;

/** Keep the board's own call stops and background verdicts. Only a change in the visible states reaches the rail. */
export const RailChecks = memo(function RailChecks({
	publish,
}: {
	publish: Dispatch<SetStateAction<readonly RailCheck[]>>;
}) {
	const checks = useRecentChecks();
	useLayoutEffect(() => {
		publish(previous =>
			previous.length === checks.length && previous.every((check, index) => check.state === checks[index]?.state)
				? previous
				: checks.map(({ state }) => ({ state })),
		);
	}, [checks, publish]);
	return null;
});
