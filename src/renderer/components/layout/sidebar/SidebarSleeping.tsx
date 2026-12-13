/**
 * A project's sleeping rows (`RowGroup.sleeping`, the sidebar header's Hide sleeping) folded under one quiet line,
 * "3 sleeping", that opens them in place. Orca's Hide sleeping filter removes them from the list
 * (shared/workspace-view/workspace-row-filters.ts:118-125); here the line keeps them one click away. This computer's
 * projects and a paired computer's alike; folded again on each launch.
 */
import { Moon } from "lucide-react";
import type { ReactNode } from "react";
import type { RowGroup, RowSession } from "../../../../shared/sidebar-rows";
import { useT } from "../../../lib/i18n";
import { Collapse, DisclosureButton } from "../../common";

type RenderRow = (session: RowSession) => ReactNode;

function SleepingRows({ rows, renderRow }: { rows: RowSession[]; renderRow: RenderRow }) {
	return <div className="space-y-px">{rows.map(row => renderRow(row))}</div>;
}

/** Runs inside the project's Collapse. A closed project builds no rows, and a sleeping one
 * is rendered only while the inner Collapse mounts its children (including the exit animation). */
export function SidebarGroupRows({
	group,
	renderRow,
	open,
	onToggle,
	rovingKey,
	children,
}: {
	group: RowGroup;
	renderRow: RenderRow;
	open: boolean;
	onToggle: () => void;
	rovingKey: string;
	/** Tasks being created follow the awake rows. */
	children: ReactNode;
}) {
	const t = useT();
	const count = group.sleeping.length;
	const sleeping = count ? new Set(group.sleeping) : null;
	const awake: ReactNode[] = [];
	const folded: RowSession[] = [];
	for (const session of group.sessions) {
		if (sleeping?.has(session.path)) folded.push(session);
		else awake.push(renderRow(session));
	}
	return (
		<>
			{awake}
			{children}
			{count > 0 && (
				<div data-sidebar-sleeping={count}>
					<DisclosureButton
						className="omp-sidebar-head gap-1.5 rounded-(--sc-radius-md) pr-1 pl-2 text-sc-xs text-(--sc-text-subtle) hover:bg-(--sc-hover) hover:text-(--sc-text)"
						data-roving-item={rovingKey}
						data-sidebar-sleeping-toggle
						onToggle={onToggle}
						open={open}
						tabIndex={-1}
					>
						<Moon aria-hidden className="size-(--sc-icon-sm) shrink-0" />
						<span className="min-w-0 truncate">{t("sidebar.sleeping", { count })}</span>
					</DisclosureButton>
					<Collapse open={open}>
						<SleepingRows rows={folded} renderRow={renderRow} />
					</Collapse>
				</div>
			)}
		</>
	);
}
