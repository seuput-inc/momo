/**
 * A bot item's link to a session (`momo_item`'s session link) and the words a linked worker is shown by. Pure: the
 * reads are `hooks/use-item-links.ts`.
 */
export interface ItemLink {
	/** Set for a done item, including those outside the loaded archive pages. */
	doneId?: string;
	session: string;
	number: number;
	title: string;
}

/** The words a linked worker is shown by: the item's number and title. */
export function itemLinkTitle(link: Pick<ItemLink, "number" | "title">): string {
	return link.title ? `#${link.number} ${link.title}` : `#${link.number}`;
}

/** The item a session is shown by among `links`: its newest one, when several name it. */
export function newestItemLink(
	links: readonly ItemLink[] | undefined,
	session: string | undefined,
): ItemLink | undefined {
	if (!session || !links) return undefined;
	let newest: ItemLink | undefined;
	for (const link of links) if (link.session === session && (!newest || link.number > newest.number)) newest = link;
	return newest;
}

export function linkedItemTitle(
	links: readonly ItemLink[] | undefined,
	session: string | undefined,
): string | undefined {
	const newest = newestItemLink(links, session);
	return newest && itemLinkTitle(newest);
}
