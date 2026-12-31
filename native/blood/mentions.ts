import { WORD_CHAR } from "../../resources/gui-bridge/word-char";
import {
	mentionAt,
	mentionOptions,
	putMention,
	spokenText,
	withMention,
} from "../../src/renderer/components/bots/rooms/room-mentions";
import type { Compare } from "./verify";

export function verifyMentions(compare: Compare) {
	const queries = [];
	for (const prefix of ["", "a", "가", "١", "_", "!", "🚀", "@a ", "x\n", "𐐀"])
		for (const tail of ["", "A", "한 글", "🚀", "a@b", "a\nb", "@", " a", "x\r", "a @z"]) {
			const text = prefix + "@" + tail;
			const wordUnits = text.split("").map(c => WORD_CHAR.test(c));
			let caret = 0;
			for (const c of text) {
				queries.push({ text, wordUnits, caret });
				caret += c.length;
			}
			queries.push({ text, wordUnits, caret });
		}
	compare("mention_query", queries, q => mentionAt(q.text, q.caret));

	const names = ["Blue Ada", "Ada", "ALL", "한 글", "전체", "İpek", "🚀 Ada"];
	const searches = [];
	for (let n = 0; n <= names.length; n++)
		for (const korean of [false, true])
			for (const query of ["", "A", "aL", "all", "Ad", "Blue", "글", "전", "전체", "İ", "🚀", "da", " "]) {
				const members = names
					.slice(0, n)
					.map((name, i) => ({ name, id: i === 2 ? "all" : String(i), lower: name.toLowerCase() }));
				searches.push({ members, korean, query, wanted: query.toLowerCase() });
			}
	compare("mention_options", searches, q =>
		mentionOptions(q.query, q.members, q.korean).map(o =>
			o.kind === "bot" ? "bot:" + o.bot.id : "everyone:" + o.name,
		),
	);

	const heads = ["", " ", "안녕 ", "🚀", "a\n", "@old ", "x\t", "."];
	const tails = ["", " ", "  end", "\t", "\n", "끝", "🚀"];
	const choices = ["Ada", "Blue Ada", "한글", "🚀"];
	const replacements = [];
	for (const head of heads)
		for (const query of ["", "a", "한 글", "🚀"])
			for (const tail of tails)
				for (const name of choices)
					replacements.push({ text: head + "@" + query + tail, start: head.length, query, name });
	compare("mention_replace", replacements, r => withMention(r.text, r, r.name));

	const insertions = [];
	for (const head of [...heads, "ab", "한", "\u00a0", "\ufeff", "\u200b"])
		for (const tail of tails)
			for (const name of choices) insertions.push({ text: head + tail, caret: head.length, name });
	compare("mention_put", insertions, r => putMention(r.text, r.caret, r.name));

	const posts = new Set<string>();
	for (const prefix of ["", "🚀 ", "@a ", "`before\n", "a\n~~~\nb\n~~~\n"])
		for (const code of [
			"plain",
			"`@x`",
			"``@x`a``",
			"`@x",
			"`a``b",
			"`가\n@x`",
			"~~~\n@x",
			"~~~\n🚀\n~~~\n",
			"```ts\n@x\n```\n",
		])
			for (const suffix of ["", " @b", "`", "\n@b", "\n~~~\n", "\n`@a`"]) posts.add(prefix + code + suffix);
	compare(
		"mention_prose",
		[...posts].flatMap(text => [false, true].map(streaming => ({ text, streaming }))),
		r => spokenText(r.text, r.streaming),
	);
}
