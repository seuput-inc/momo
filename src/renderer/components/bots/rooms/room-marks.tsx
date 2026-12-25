/**
 * The `@names` in a room's posts: every member and the everyone address a post's words call is a soft chip, and a click
 * puts it in the box. Code, links and addresses keep their `@` as it is: the pass reads the rendered text, never the
 * source, and leaves out what is in code or in a link.
 */
import type { Element, ElementContent, Root } from "hast";
import { createContext, type ReactNode, useContext, useMemo } from "react";
import type { Components } from "react-markdown";
import { useT } from "../../../lib/i18n";
import type { MarkdownMarks } from "../../../lib/markdown";
import { LinkButton } from "../../common";
import { mentionsIn } from "./room-mentions";

/** Puts `@name` in the room's box. */
export const RoomMention = createContext<(name: string) => void>(() => {});

const KEEP = new Set(["a", "code", "pre", "math", "svg"]);

function markIn(parent: Root | Element, names: readonly string[]): void {
	const children = (parent.children as ElementContent[]).flatMap((child): ElementContent[] => {
		if (child.type === "element") {
			if (!KEEP.has(child.tagName)) markIn(child, names);
			return [child];
		}
		if (child.type !== "text" || !child.value.includes("@")) return [child];
		const { value } = child;
		const parts: ElementContent[] = [];
		let from = 0;
		for (const { start, end, name } of mentionsIn(value, names)) {
			if (start > from) parts.push({ type: "text", value: value.slice(from, start) });
			const said: ElementContent = { type: "text", value: value.slice(start, end) };
			parts.push({ type: "element", tagName: "span", properties: { dataRoomMention: name }, children: [said] });
			from = end;
		}
		if (from < value.length) parts.push({ type: "text", value: value.slice(from) });
		return parts;
	});
	parent.children = children;
}

function MentionChip({ name, children }: { name: string; children?: ReactNode }) {
	const t = useT();
	const put = useContext(RoomMention);
	return (
		<LinkButton
			className="omp-room-mention"
			data-room-mention={name}
			onClick={() => put(name)}
			title={t("bots.groups.mentionOne", { name })}
		>
			{children}
		</LinkButton>
	);
}

const COMPONENTS: Components = {
	span: ({ node: _node, children, ...props }) => {
		const name = (props as Record<string, unknown>)["data-room-mention"];
		return typeof name === "string" ? (
			<MentionChip name={name}>{children}</MentionChip>
		) : (
			<span {...props}>{children}</span>
		);
	},
};

/** The marks for a room whose members are called `names`. */
export function useMentionMarks(names: readonly string[]): MarkdownMarks {
	const key = JSON.stringify(names);
	return useMemo(() => {
		const called: string[] = JSON.parse(key);
		return { key, rehype: () => (tree: Root) => markIn(tree, called), components: COMPONENTS };
	}, [key]);
}
