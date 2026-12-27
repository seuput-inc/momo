import { Ban, CircleX } from "lucide-react";
import type { ReactNode } from "react";
import { cx } from "../../lib/format";
import { Spinner, StatusDot } from "../common";

export type RunningIndicator = "spinner" | "dot";

/** The one status/kind icon slot of a step row: live, failed, stopped, or the kind icon when done. */
export function ToolStatusIcon({
	state,
	runningIndicator,
	kindIcon,
}: {
	state: "running" | "error" | "aborted" | "done";
	runningIndicator: RunningIndicator;
	kindIcon: ReactNode;
}) {
	return (
		<span
			aria-hidden
			data-step-state={state}
			className={cx(
				"omp-tool-status-icon flex size-(--sc-icon-sm) shrink-0 items-center justify-center [&>svg]:size-(--sc-icon-sm)",
				state === "error" ? "text-(--sc-danger)/70" : "text-(--sc-text-subtle)",
			)}
		>
			{state === "running" ? (
				runningIndicator === "spinner" ? (
					<Spinner size="sm" spin />
				) : (
					<StatusDot decorative pulse={false} tone="working" />
				)
			) : state === "error" ? (
				<CircleX />
			) : state === "aborted" ? (
				<Ban />
			) : (
				kindIcon
			)}
		</span>
	);
}
