/**
 * Log panel: subscribes to batched `log:line` IPC, keeps a 1000-line ring buffer,
 * with search/level filters and pin-aware auto-scroll. The core sends `log:line` only
 * to a window that follows the lines: the panel's snapshot asks to follow them, and
 * the window's last panel to close stops them.
 */

import { ArrowDown, Download, ScrollText } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { LogBatch } from "../../../shared/ipc-types";
import { errorDetail } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { Button, CopyButton, EmptyState, IconButton, SearchField, Select } from "../common";
import { PanelToolbar } from "./PanelChrome";
import { PanelRetryNotice } from "./panel-primitives";

const MAX_LINES = 1000;
type LogLevel = "info" | "warn" | "error" | "other";
interface LogLine {
	seq: number;
	text: string;
	level: LogLevel;
}

const LEVEL_CLASS: Record<LogLevel, string> = {
	info: "text-(--sc-text-muted)",
	warn: "text-(--sc-warning)",
	error: "text-(--sc-danger)",
	other: "text-(--sc-text-subtle)",
};

const LEVEL_OPTIONS = ["all", "info", "warn", "error"] as const;

/** This window's open log panels; the live lines follow while one is open. */
let openPanels = 0;

function detectLevel(text: string): LogLevel {
	const lower = text.toLowerCase();
	if (/\b(error|err!|fatal)\b/.test(lower)) return "error";
	if (/\b(warn|warning)\b/.test(lower)) return "warn";
	return /\binfo\b/.test(lower) ? "info" : "other";
}

export function LogPanel() {
	const t = useT();
	const [lines, setLines] = useState<LogLine[]>([]);
	const [query, setQuery] = useState("");
	const [levelFilter, setLevelFilter] = useState<"all" | LogLevel>("all");
	const [pinned, setPinned] = useState(true);
	const [error, setError] = useState<string | null>(null);
	const scrollRef = useRef<HTMLDivElement>(null);

	const applyBatch = useCallback((batch: LogBatch): void => {
		setLines(previous => {
			const all = new Map(previous.map(line => [line.seq, line]));
			batch.lines.forEach((text, index) => {
				const seq = batch.nextSequence - batch.lines.length + index;
				all.set(seq, { seq, text, level: detectLevel(text) });
			});
			return [...all.values()].sort((a, b) => a.seq - b.seq).slice(-MAX_LINES);
		});
	}, []);

	const reload = useCallback((): void => {
		setError(null);
		void window.omp.runtime
			.logSnapshot({ follow: true })
			.then(applyBatch)
			.catch(cause => setError(errorDetail(cause)));
	}, [applyBatch]);

	useEffect(() => {
		const unsubscribe = window.omp.events.onLogBatch(applyBatch);
		openPanels += 1;
		reload();
		return () => {
			unsubscribe();
			openPanels -= 1;
			// A failure has nobody to tell: a core that cannot answer keeps no follower either.
			if (openPanels === 0) void window.omp.runtime.logSnapshot({ follow: false }).catch(() => undefined);
		};
	}, [applyBatch, reload]);

	const filtered = useMemo(() => {
		const q = query.trim().toLowerCase();
		return lines.filter(
			line => (levelFilter === "all" || line.level === levelFilter) && (!q || line.text.toLowerCase().includes(q)),
		);
	}, [lines, query, levelFilter]);

	useEffect(() => {
		const el = scrollRef.current;
		if (pinned && el) el.scrollTop = filtered.length === 0 ? 0 : el.scrollHeight;
	}, [pinned, filtered]);

	const filteredText = () => filtered.map(line => line.text).join("\n");

	const exportLogs = () => {
		const url = URL.createObjectURL(new Blob([filteredText()], { type: "text/plain;charset=utf-8" }));
		Object.assign(document.createElement("a"), {
			href: url,
			download: `omp-logs-${new Date().toISOString().replace(/[:.]/g, "-")}.log`,
		}).click();
		window.setTimeout(() => URL.revokeObjectURL(url), 1000);
	};

	return (
		<div className="flex h-full min-h-0 min-w-0 flex-col">
			<PanelToolbar>
				<Select
					value={levelFilter}
					aria-label={t("logPanel.title")}
					controlSize="sm"
					onChange={event => setLevelFilter(event.target.value as "all" | LogLevel)}
					options={LEVEL_OPTIONS.map(level => ({ value: level, label: t(`logPanel.level.${level}`) }))}
				/>
				<div className="min-w-40 flex-1 basis-40">
					<SearchField
						controlSize="sm"
						label={t("logPanel.searchLabel")}
						onValueChange={setQuery}
						placeholder={t("logPanel.placeholder")}
						value={query}
					/>
					<span className="sr-only">{t("logPanel.scope")}</span>
				</div>
				{filtered.length > 0 && (
					<span className="text-sc-xs whitespace-nowrap tabular-nums text-(--sc-text-subtle)" data-log-count>
						{t("logPanel.lineCount", { count: filtered.length })}
					</span>
				)}
				<div className="ml-auto flex shrink-0 items-center gap-1">
					<CopyButton disabled={filtered.length === 0} label={t("logPanel.copy")} text={filteredText} />
					<IconButton
						disabled={filtered.length === 0}
						icon={<Download />}
						label={t("logPanel.export")}
						onClick={exportLogs}
						size="sm"
					/>
				</div>
			</PanelToolbar>
			<div className="relative min-h-0 flex-1">
				<div
					className="h-full overflow-y-auto px-3 py-1 font-mono text-sc-xs leading-(--sc-leading-normal)"
					onScroll={event => {
						const el = event.currentTarget;
						setPinned(el.scrollHeight - el.scrollTop - el.clientHeight < 24);
					}}
					ref={scrollRef}
				>
					{error ? (
						<PanelRetryNotice
							className="px-2 font-sans"
							detail={error}
							onRetry={reload}
							title={t("logPanel.loadFailed")}
						/>
					) : filtered.length === 0 ? (
						<EmptyState
							className="font-sans"
							icon={<ScrollText />}
							size="sm"
							title={t(lines.length === 0 ? "logPanel.waiting" : "logPanel.noMatch")}
							actions={
								lines.length > 0 ? (
									<Button
										size="sm"
										variant="secondary"
										onClick={() => {
											setQuery("");
											setLevelFilter("all");
										}}
									>
										{t("common.clear")}
									</Button>
								) : undefined
							}
						/>
					) : (
						filtered.map(line => (
							<div className={`break-all whitespace-pre-wrap ${LEVEL_CLASS[line.level]}`} key={line.seq}>
								{line.text}
							</div>
						))
					)}
				</div>
				{!pinned && (
					<Button
						className="absolute right-3 bottom-3"
						icon={<ArrowDown />}
						onClick={() => {
							if (scrollRef.current) scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
							setPinned(true);
						}}
						size="sm"
						variant="secondary"
					>
						{t("logPanel.latest")}
					</Button>
				)}
			</div>
		</div>
	);
}
