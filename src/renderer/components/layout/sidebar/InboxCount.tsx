import { useQuestionInbox } from "../../../hooks/use-question-inbox";
import { useT } from "../../../lib/i18n";
import { Badge } from "../../common";

export function InboxCount() {
	const count = useQuestionInbox().length;
	return count ? <Badge size="xs">{count}</Badge> : null;
}

/**
 * The rail's Questions badge: the unanswered count stays in view wherever the list is or whatever page shows (Orca's
 * Activity dot on its rail), said to a screen reader through `id` (the button's `aria-describedby`).
 */
export function InboxRailCount({ id }: { id: string }) {
	const t = useT();
	const count = useQuestionInbox().length;
	return (
		<>
			<span className="sr-only" id={id}>
				{count ? t("sidebar.rail.unanswered", { count }) : ""}
			</span>
			{count > 0 && (
				<Badge aria-hidden className="omp-app-rail-badge" data-rail-badge="questions" size="xs">
					{count}
				</Badge>
			)}
		</>
	);
}
