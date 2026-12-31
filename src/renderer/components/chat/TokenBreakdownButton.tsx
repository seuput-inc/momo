import { ChartPie } from "lucide-react";
import { useRef, useState } from "react";
import { useT } from "../../lib/i18n";
import { IconButton } from "../common";
import type { TokenCounts } from "./token-counts";
import { useViewChunk, viewChunk } from "./view-chunk";

const details = viewChunk(() => import("./TokenBreakdown"));
const preload = () => void details.preload().catch(() => {});

export function TokenBreakdownButton({ counts, turn }: { counts: TokenCounts; turn: boolean }) {
	const t = useT();
	const anchor = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState<boolean>();
	const Panel = useViewChunk(details, open === true)?.default;
	if (!(counts.input + counts.cacheRead + counts.output)) return null;
	const label = t(turn ? "chat.tokens.turn" : "chat.tokens.request");
	return (
		<>
			<IconButton
				aria-expanded={!!open}
				aria-haspopup="dialog"
				icon={<ChartPie aria-hidden />}
				label={label}
				onClick={() => setOpen(!open)}
				onFocus={preload}
				onPointerEnter={preload}
				ref={anchor}
				size="inline"
			/>
			{Panel && open !== undefined && (
				<Panel anchorRef={anchor} ariaLabel={label} counts={counts} onClose={() => setOpen(false)} open={open} />
			)}
		</>
	);
}
