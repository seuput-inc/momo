/**
 * Source view: one row per line with line number, lazy highlight.js tokens,
 * wrap toggle, and inline git blame (FR87; Orca's git-blame-presentation.ts).
 */
import { GitCommitHorizontal, WrapText } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import type { RpcGitBlame } from "../../../../shared/rpc-types";
import { cx, formatAgo } from "../../../lib/format";
import { getLoadedHljs, type HighlightToken, loadHljs, splitHighlightedLines } from "../../../lib/highlight";
import { useT } from "../../../lib/i18n";
import { revealAndFocus } from "../../../lib/reveal-focus";
import { useTabRpc } from "../../../lib/tab-rpc";
import { Button, IconButton } from "../../common";

/** The Blame column's read: `null` while it is read, `"failed"` outside git or when git refused. */
export type BlameRead = RpcGitBlame | "failed" | null;
/** Above this many characters the view shows plain text (grammar scan cost). */
export const CODE_HIGHLIGHT_CHAR_CAP = 300_000;
const INITIAL_LINES = 5000;

function highlightLines(code: string, language: string): HighlightToken[][] | null {
	if (language === "plaintext" || code.length > CODE_HIGHLIGHT_CHAR_CAP) return null;
	const hljs = getLoadedHljs();
	if (!hljs?.getLanguage(language)) return null;
	try {
		return splitHighlightedLines(hljs.highlight(code, { language, ignoreIllegals: true }).value);
	} catch {
		return null;
	}
}

function useToggleButton(icon: ReactNode, labelKey: string, extra?: Record<string, true>) {
	const t = useT();
	const [on, setOn] = useState(false);
	return {
		on,
		toggle: (
			<IconButton {...extra} icon={icon} label={t(labelKey)} onClick={() => setOn(v => !v)} pressed={on} size="sm" />
		),
	};
}

/** Wrap state plus its toolbar button; each text view owns one. */
export function useWrapToggle(): { wrap: boolean; toggle: ReactNode } {
	const { on, toggle } = useToggleButton(<WrapText />, "fileViewer.wrap");
	return { wrap: on, toggle };
}

const BLAME_ATTR = { "data-blame-toggle": true } as const;

/** Blame state plus its toolbar button (off by default); `blame` is undefined while off. */
export function useBlameToggle(path: string): { blame: BlameRead | undefined; toggle: ReactNode } {
	const rpc = useTabRpc();
	const { on, toggle } = useToggleButton(<GitCommitHorizontal />, "fileViewer.blame", BLAME_ATTR);
	const [read, setRead] = useState<BlameRead>(null);
	useEffect(() => {
		if (!on) return;
		let active = true;
		setRead(null);
		rpc.command({ type: "get_git_blame", path }).then(
			res => active && setRead(res.success ? (res.data as RpcGitBlame) : "failed"),
			() => active && setRead("failed"),
		);
		return () => {
			active = false;
		};
	}, [on, path, rpc]);
	return { blame: on ? read : undefined, toggle };
}

export function CodeView({
	code,
	language,
	wrap,
	targetLine,
	blame,
}: {
	code: string;
	language: string;
	wrap: boolean;
	targetLine?: number | null;
	blame?: BlameRead;
}) {
	const t = useT();
	const [hljsReady, setHljsReady] = useState(() => getLoadedHljs() !== null);
	const [showAll, setShowAll] = useState(false);
	const targetRef = useRef<HTMLSpanElement>(null);

	useEffect(() => {
		if (hljsReady || language === "plaintext" || code.length > CODE_HIGHLIGHT_CHAR_CAP) return;
		let cancelled = false;
		void loadHljs().then(() => {
			if (!cancelled) setHljsReady(true);
		});
		return () => {
			cancelled = true;
		};
	}, [hljsReady, language, code.length]);

	const highlighted = useMemo(() => (hljsReady ? highlightLines(code, language) : null), [code, language, hljsReady]);
	const plainLines = useMemo(() => (highlighted ? null : code.split("\n")), [code, highlighted]);
	const lineCount = highlighted ? highlighted.length : (plainLines?.length ?? 0);
	const target = targetLine && lineCount > 0 ? Math.min(targetLine, lineCount) : null;
	const visible = showAll || (target ?? 0) > INITIAL_LINES ? lineCount : Math.min(lineCount, INITIAL_LINES);
	const gutterWidth = `calc(${String(lineCount).length}ch + 1.5rem)`;

	useEffect(() => {
		if (target !== null) targetRef.current?.scrollIntoView?.({ block: "center" });
	}, [target]);

	const annotate = blame !== undefined && blame !== "failed";
	const read = blame && blame !== "failed" ? blame : null;
	const lineClass = cx(
		"pr-3",
		wrap ? "min-w-0 flex-1 [overflow-wrap:anywhere] whitespace-pre-wrap" : "whitespace-pre",
	);

	return (
		<>
			{blame === "failed" && (
				<p className="m-0 px-3 pt-2 text-sc-xs text-(--sc-text-muted)" data-blame-unavailable>
					{t("fileViewer.blameUnavailable")}
				</p>
			)}
			<pre
				className={cx(
					"m-0 py-2 font-mono text-sc-sm leading-(--sc-leading-normal) text-(--sc-text)",
					wrap ? "w-full" : "w-max min-w-full",
				)}
				data-code-view
				data-highlighted={highlighted ? "true" : undefined}
				data-language={language}
			>
				{Array.from({ length: visible }, (_, i) => {
					const tokens = highlighted?.[i];
					const isTarget = target === i + 1;
					const owner = read?.lines[i];
					const commit =
						owner !== undefined && (i === 0 || read?.lines[i - 1] !== owner) ? read?.commits[owner] : undefined;
					return (
						<span
							className={cx("flex", isTarget && "bg-(--sc-accent-soft)")}
							data-line={i + 1}
							data-target-line={isTarget ? "true" : undefined}
							key={i}
							ref={isTarget ? targetRef : undefined}
						>
							<span
								aria-hidden
								className={cx(
									"sticky left-0 shrink-0 select-none pr-3 pl-2 text-right",
									isTarget
										? "bg-(--sc-selection) text-(--sc-text)"
										: "bg-(--sc-surface-elevated) text-(--sc-text-muted)",
								)}
								data-line-number
								style={{ width: gutterWidth }}
							>
								{i + 1}
							</span>
							{annotate && (
								<span
									className={cx(
										"w-[24ch] shrink-0 select-none truncate pr-3 pl-2 text-(--sc-text-muted)",
										commit && i > 0 && "border-t border-(--sc-line)",
									)}
									data-blame-line={commit ? commit.shortSha : undefined}
									title={commit && !commit.uncommitted ? commit.summary : undefined}
								>
									{commit &&
										(commit.uncommitted
											? t("fileViewer.blameUncommitted")
											: `${commit.shortSha} ${commit.author} · ${formatAgo(commit.date)}`)}
								</span>
							)}
							<span className={lineClass}>
								{tokens
									? tokens.map((token, k) =>
											token.className ? (
												<span className={token.className} key={k}>
													{token.text}
												</span>
											) : (
												token.text
											),
										)
									: plainLines?.[i]}
								{"\n"}
							</span>
						</span>
					);
				})}
			</pre>
			{visible < lineCount && (
				<div className="px-3 pb-3">
					<Button
						onClick={e => {
							const pre = e.currentTarget.parentElement?.previousElementSibling;
							revealAndFocus(
								e.currentTarget,
								() => setShowAll(true),
								() => pre?.children[visible],
							);
						}}
						size="sm"
						variant="ghost"
					>
						{t("fileViewer.showAllLines", { count: lineCount })}
					</Button>
				</div>
			)}
		</>
	);
}
