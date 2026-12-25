/**
 * What the owner opened while a member was still writing it, by member and the post it answers: the row that shows the
 * words goes once they are posted, so the post that takes its place starts open.
 */
import { useState } from "react";
import type { RoomMessage, RoomTurn } from "../../../../shared/bots";

/** A question still open, and the post that asked it. */
export interface OpenAsk {
	message: RoomMessage;
	turn: RoomTurn;
}

interface Opened {
	/** The `seq` of the post each member was answering when its words were opened. */
	writing: Readonly<Record<string, number>>;
	posts: ReadonlySet<string>;
}

export function useOpened(messages: readonly RoomMessage[], asks: ReadonlyMap<string, OpenAsk>) {
	const [opened, setOpened] = useState<Opened>({ writing: {}, posts: new Set() });
	const isOpen = (bot: string) => opened.writing[bot] !== undefined;
	const ended = Object.entries(opened.writing).filter(([bot, seq]) => asks.get(bot)?.message.seq !== seq);
	// While drawing, so the post is open in the first frame that has it.
	if (ended.length > 0) {
		const writing = { ...opened.writing };
		const posts = new Set(opened.posts);
		for (const [bot, seq] of ended) {
			delete writing[bot];
			const post = messages.findLast(message => message.author === bot && message.seq > seq);
			if (post) posts.add(post.id);
		}
		setOpened({ writing, posts });
	}
	const setOpen = (bot: string, open: boolean) =>
		setOpened(held => {
			const { [bot]: _, ...writing } = held.writing;
			const seq = asks.get(bot)?.message.seq;
			return { ...held, writing: open && seq !== undefined ? { ...writing, [bot]: seq } : writing };
		});
	return { isOpen, setOpen, startsOpen: (post: string) => opened.posts.has(post) };
}
