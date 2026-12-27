import type { HomeBlocked } from "../../../shared/home-repo";
import { uiLocale } from "../../lib/format";
import { fill, useHomeWords } from "../../locales/home-repo";
import { Badge, InlineNotice, PathText } from "../common";
import { blockedTitle } from "./home-actions";

/** Show only the service's safe paths and translated categories, never the rejected text or raw error. */
export function BlockedFiles({ blocked }: { blocked: HomeBlocked }) {
	const words = useHomeWords();
	const files = blocked.files.slice(0, 5);
	const more = blocked.total - files.length;
	return (
		<div className="min-w-0 max-w-lg" data-home-blocked role="alert">
			<InlineNotice className="py-0.5!" title={blockedTitle(words, blocked)} tone="danger" />
			<ul className="grid grid-cols-[minmax(0,max-content)_max-content] gap-x-4 text-sc-xs">
				{files.map(({ path, reason }, index) => (
					<li className="col-span-full grid h-7 grid-cols-subgrid items-center" key={`${index}:${path}`}>
						<PathText
							className="[&>span:last-child]:max-w-full [&>span:last-child]:truncate"
							path={path}
							tail={12}
						/>
						<Badge className="justify-self-start" data-home-reason={reason} variant="warning">
							{words.reasons[reason]}
						</Badge>
					</li>
				))}
			</ul>
			{more > 0 && (
				<p className="mt-0.5 text-sc-xs text-(--sc-text-muted)" data-home-more>
					{fill(blocked.truncated ? words.blockedMoreMinimum : words.blockedMore, {
						n: more.toLocaleString(uiLocale()),
					})}
				</p>
			)}
		</div>
	);
}
