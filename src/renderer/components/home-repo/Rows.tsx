/** The still rows a pane of this page shows before its first answer. */
import { useT } from "../../lib/i18n";
import { SkeletonRows } from "../common";

const WIDTHS = [72, 56, 84, 48, 66, 78, 52, 60];

export function Rows({ count }: { count: number }) {
	return <SkeletonRows label={useT()("common.loading")} widths={WIDTHS.slice(0, count)} />;
}
