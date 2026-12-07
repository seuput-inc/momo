import type { ReactNode } from "react";
import { basename } from "../../../lib/format";
import { FileActions } from "./file-actions";
import { PathLink } from "./PathLink";

/**
 * A file the transcript names but does not draw: its icon and basename. The
 * name opens the file natively (falling back to revealing it; a remote tab's
 * file opens in the Files viewer); the whole path is the name's tooltip.
 */
export function FileChip({
	path,
	label,
	icon,
	note,
	actions = false,
	...data
}: {
	path: string;
	label?: string;
	icon: ReactNode;
	note?: string;
	actions?: boolean;
} & Record<`data-${string}`, string | boolean | undefined>) {
	const name = label || basename(path) || path;
	return (
		<span {...data} className="omp-file-chip">
			{icon}
			<PathLink path={path} className="omp-file-chip-name font-mono">
				{name}
			</PathLink>
			{note ? <span className="omp-file-chip-note">{note}</span> : null}
			{actions ? <FileActions name={name} path={path} /> : null}
		</span>
	);
}
