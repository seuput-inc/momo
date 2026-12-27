import type { ComponentPropsWithRef } from "react";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useModelWait } from "../../lib/model-wait";
import { LiveText } from "../common";
import { ToolStatusIcon } from "../tools/ToolStatusIcon";

export function WorkFrame({ className, ...props }: ComponentPropsWithRef<"section">) {
	return <section className={cx("omp-execution-group min-w-0", className)} {...props} />;
}

/** The same single line before the first event and between tool calls. */
export function WorkProgress({ wait }: { wait?: string | null }) {
	const t = useT();
	return (
		<div className="omp-thinking-block omp-thinking-block--pulse flex items-center text-sc-sm text-(--sc-text-subtle)">
			<ToolStatusIcon kindIcon={null} runningIndicator="dot" state="running" />
			{wait ? (
				<span data-model-wait>{wait}</span>
			) : (
				<LiveText className="omp-thinking-state" state="turn" text={t("chat.thinking.live")} />
			)}
		</div>
	);
}

export function WorkCardPending() {
	const modelWait = useModelWait();
	return (
		<div className="omp-live-step omp-execution-group-body" data-state="running" data-pending>
			<WorkProgress wait={modelWait} />
		</div>
	);
}
