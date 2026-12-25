import { MessageCircleQuestion } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { BtwHistoryRecord, BtwHistoryTurn, RpcBtwFrame } from "../../../shared/rpc-types";
import { errorDetail } from "../../lib/error-detail";
import { copyText } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import { acceptsActiveTabEvents } from "../../lib/tab-routing";
import { useTabCommand } from "../../stores/session-runtime-context";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, InlineNotice, Modal, Spinner, TextArea } from "../common";

function applyBtwFrame(record: BtwHistoryRecord | undefined, frame: RpcBtwFrame): BtwHistoryRecord | undefined {
	if (frame.type === "btw_record") return frame.record;
	if (!record) return undefined;
	const latest: BtwHistoryTurn = record.followUps?.at(-1) ?? record;
	const patched = { ...latest, answer: latest.answer + frame.delta };
	return record.followUps?.length
		? { ...record, followUps: [...record.followUps.slice(0, -1), patched] }
		: { ...record, ...patched };
}

export function BtwDialog() {
	const t = useT();
	const command = useTabCommand();
	const generation = useRef(0);
	const pending = useRef(new Map<string, RpcBtwFrame[]>());
	const activeId = useRef<string | null>(null);
	const [draft, setDraft] = useState("");
	const question = useUiStore(s => s.btwRequest);
	const closeStore = useUiStore(s => s.closeBtw);
	const [record, setRecord] = useState<BtwHistoryRecord | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [starting, setStarting] = useState(false);

	// biome-ignore lint/correctness/useExhaustiveDependencies: changing the bound task invalidates pending answers.
	useEffect(() => {
		generation.current++;
		pending.current.clear();
		activeId.current = null;
		setRecord(null);
		setError(null);
		setStarting(false);
		setDraft(question ?? "");
		if (question === null) return;
		const off = window.omp.events.onBtwFrame(frame => {
			if (!acceptsActiveTabEvents()) return;
			const id = frame.type === "btw_record" ? frame.record.id : frame.recordId;
			if (id === activeId.current) return setRecord(cur => applyBtwFrame(cur ?? undefined, frame) ?? cur);
			const list = pending.current.get(id);
			if (list) list.push(frame);
			else pending.current.set(id, [frame]);
		});
		return () => {
			generation.current++;
			off();
		};
	}, [question, command]);

	const turn: BtwHistoryTurn | undefined = record ? (record.followUps?.at(-1) ?? record) : undefined;
	const running = starting || turn?.status === "running";

	const ask = async () => {
		if (!draft.trim() || running) return;
		const version = generation.current;
		activeId.current = null;
		pending.current.clear();
		setError(null);
		setRecord(null);
		setStarting(true);
		try {
			const res = await command({ type: "btw", question: draft.trim() });
			if (generation.current !== version) return;
			if (!res.success) throw new Error(res.error);
			let adopted: BtwHistoryRecord | undefined = (res.data as { record: BtwHistoryRecord }).record;
			activeId.current = adopted.id;
			for (const frame of pending.current.get(adopted.id) ?? []) adopted = applyBtwFrame(adopted, frame);
			pending.current.clear();
			setRecord(adopted ?? null);
		} catch (cause) {
			if (generation.current === version) setError(errorDetail(cause));
		} finally {
			if (generation.current === version) setStarting(false);
		}
	};

	const cancel = () => {
		const id = activeId.current;
		if (id && turn?.status === "running") void command({ type: "btw_cancel", recordId: id }).catch(() => {});
	};

	const copyAnswer = async () => {
		if (!turn?.answer.trim()) return;
		toast(
			(await copyText(turn.answer))
				? { variant: "success", message: t("btw.copied") }
				: { variant: "error", message: t("btw.copyFailed") },
		);
	};

	const failure = error ?? (turn?.status === "error" ? (turn.error ?? t("btw.failed")) : null);
	const cancelled = turn?.status === "cancelled" || turn?.status === "interrupted";

	return (
		<Modal
			footer={
				<>
					<Button
						disabled={running || !turn?.answer.trim()}
						onClick={() => void copyAnswer()}
						size="sm"
						variant="secondary"
					>
						{t("btw.copy")}
					</Button>
					{running ? (
						<Button disabled={starting} onClick={cancel} size="sm" variant="secondary">
							{t("btw.cancel")}
						</Button>
					) : (
						<Button disabled={!draft.trim()} onClick={() => void ask()} size="sm" variant="primary">
							{t("btw.ask")}
						</Button>
					)}
				</>
			}
			onClose={() => {
				cancel();
				closeStore();
			}}
			open={question !== null}
			size="lg"
			title={t("btw.title")}
		>
			<div className="mb-4 flex items-start gap-2.5 text-sc-sm text-(--sc-text-muted)">
				<MessageCircleQuestion aria-hidden className="mt-2 size-(--sc-icon-md) shrink-0" />
				<TextArea
					aria-label={t("btw.title")}
					disabled={running}
					onChange={e => setDraft(e.target.value)}
					rows={3}
					value={draft}
				/>
			</div>
			{failure ? (
				<InlineNotice live title={failure} tone="danger" />
			) : turn?.answer ? (
				<div className="max-h-[55vh] overflow-y-auto pr-1">
					<MarkdownRenderer content={turn.answer} streaming={running} />
					{cancelled && <div className="mt-2 text-sc-sm text-(--sc-text-muted)">{t("btw.cancelled")}</div>}
				</div>
			) : running ? (
				<div
					className="flex items-center justify-center gap-2 py-16 text-sc-sm text-(--sc-text-muted)"
					role="status"
				>
					<Spinner size="sm" /> {t("btw.thinking")}
				</div>
			) : cancelled ? (
				<div className="py-4 text-sc-sm text-(--sc-text-muted)">{t("btw.cancelled")}</div>
			) : null}
		</Modal>
	);
}
