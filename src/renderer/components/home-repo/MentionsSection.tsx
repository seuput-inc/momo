/** Documents that name the open one in plain words, each with one press that writes the link. */
import { useState } from "react";
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { useHomeWords } from "../../locales/home-repo";
import { InlineNotice, LinkButton, ListRow, PanelSection } from "../common";
import { errorText, maySave, reportFailure } from "./home-actions";
import { linkMention, type UnlinkedMention, useMentions } from "./use-mentions";

export function MentionsSection({
	node,
	markdown,
	backlinks,
	nodes,
	index,
	onOpen,
}: {
	node: HomeNode | undefined;
	markdown: string | undefined;
	backlinks: readonly HomeEdge[] | null;
	nodes: readonly HomeNode[];
	index: ReadonlyMap<string, string | null>;
	onOpen: (path: string) => void;
}) {
	const words = useHomeWords();
	const { target, items, error } = useMentions(node, markdown, backlinks, nodes, index);
	const [busy, setBusy] = useState<string | null>(null);
	/** Versions linked from here: the list names the newer one a moment later. */
	const [linked, setLinked] = useState<ReadonlySet<string>>(new Set());
	const keyOf = ({ source }: UnlinkedMention) => `${node?.path}\n${source.path}\n${source.blob}`;
	const shown = items?.filter(item => !linked.has(keyOf(item))) ?? [];
	const link = async (item: UnlinkedMention) => {
		if (!target || busy) return;
		setBusy(item.source.path);
		try {
			await linkMention(item.source.path, target, index);
			setLinked(done => new Set([...done, keyOf(item)]));
		} catch (failure) {
			reportFailure(words, words.failed, failure);
		} finally {
			setBusy(null);
		}
	};
	// Nothing to do here is no news: the section shows with its first find.
	if (shown.length === 0 && error === null) return null;
	return (
		<PanelSection
			className="px-1.5 pt-2 pb-1.5"
			figure={error === null ? shown.length : undefined}
			label={words.mentions}
			name="home-mentions"
		>
			{error !== null && <InlineNotice title={errorText(words, error, words.readFailed)} tone="warning" />}
			{shown.map(item => {
				const { source, mention, count } = item;
				return (
					<ListRow
						description={
							<>
								{mention.before}
								<mark className="bg-transparent font-medium text-(--sc-text)">{mention.text}</mark>
								{mention.after}
							</>
						}
						descriptionLines={2}
						key={source.path}
						meta={count > 1 ? count : undefined}
						onClick={() => onOpen(source.path)}
						rowProps={{ "data-home-mention": source.path }}
						size="sm"
						title={source.title}
						titleText={source.path}
						trailing={
							maySave() && (
								<LinkButton
									aria-busy={busy === source.path}
									aria-label={`${words.linkMention}: ${source.title}`}
									className="text-sc-xs whitespace-nowrap"
									data-home-link-mention
									disabled={busy !== null}
									onClick={() => void link(item)}
								>
									{words.linkMention}
								</LinkButton>
							)
						}
					/>
				);
			})}
		</PanelSection>
	);
}
