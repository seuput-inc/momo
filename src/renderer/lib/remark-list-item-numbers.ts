/**
 * Chat keeps each typed list number: "4." is step 4, though CommonMark renumbers a list from its first item, so
 * "1. 3. 7." read as 1, 2, 3. A list that repeats one number ("1. 1. 1.") still counts up from it, as Markdown does.
 * Kept numbers ride on `li[value]`.
 */
import type { List, ListItem } from "mdast";
import type { Extension as FromMarkdownExtension } from "mdast-util-from-markdown";
import type { Processor } from "unified";

function typedNumber(item: ListItem): unknown {
	return item.data?.hProperties?.value;
}

function keepNumber(item: ListItem, typed: number): void {
	item.data = { ...item.data, hProperties: { ...item.data?.hProperties, value: String(typed) } };
}

/** Call as each item opens, last in `children`. */
export function keepTypedListItemNumber(list: List, typed: number): void {
	const item = list.children.at(-1);
	const previous = list.children.at(-2);
	const start = list.start ?? 1;
	const keeping = previous !== undefined && typedNumber(previous) !== undefined;
	if (item === undefined || (!keeping && typed === start)) return;
	// The first different number: the repeated ones before it were typed too.
	if (!keeping) for (const earlier of list.children.slice(0, -1)) keepNumber(earlier, start);
	keepNumber(item, typed);
}

const listItemNumbersFromMarkdown: FromMarkdownExtension = {
	exit: {
		listItemValue(token) {
			const list = this.stack.at(-2);
			if (list?.type === "list") keepTypedListItemNumber(list, Number(this.sliceSerialize(token)));
		},
	},
};

export function remarkListItemNumbers(this: Processor): void {
	const data = this.data();
	data.fromMarkdownExtensions ??= [];
	data.fromMarkdownExtensions.push(listItemNumbersFromMarkdown);
}
