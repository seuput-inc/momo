/**
 * Right-side sheet for one subagent's live transcript and steer composer (`steer_subagent`).
 */

import { ArrowUp } from "lucide-react";
import { type KeyboardEvent as ReactKeyboardEvent, useLayoutEffect, useRef, useState } from "react";
import type { SubagentSnapshot } from "../../../shared/rpc-types";
import { useShellInput } from "../../hooks/use-shell-mode";
import { cx } from "../../lib/format";
import { composerEnterNewline } from "../../lib/hardware-keyboard";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { useTabRpc } from "../../lib/tab-rpc";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { IconButton, Sheet } from "../common";
import { FIELD_SIZING_SUPPORTED, fitFieldHeight } from "../layout/composer/field-height";
import { SubagentTranscript } from "./SubagentTranscript";
import { isLiveSubagentStatus, statusMeta, subagentPrimaryLabel } from "./subagent-graph";
import { useSubagentTranscript } from "./use-subagent-transcript";

export function SteerSubagentForm({ agent }: { agent: SubagentSnapshot }) {
	const t = useT();
	const rpc = useTabRpc();
	const [text, setText] = useState("");
	const [sending, setSending] = useState(false);
	const fieldRef = useRef<HTMLTextAreaElement>(null);
	const enterNewline = composerEnterNewline(
		useShellInput() === "touch",
		useUiStore(state => state.displayPreferences.mobileEnterSends === true),
	);
	const name = subagentPrimaryLabel(agent);

	// biome-ignore lint/correctness/useExhaustiveDependencies: height follows text when CSS field-sizing is absent
	useLayoutEffect(() => {
		if (fieldRef.current) fitFieldHeight(fieldRef.current, false);
	}, [text]);

	const send = async () => {
		const message = text.trim();
		if (!message || sending) return;
		setSending(true);
		try {
			const response = await rpc.steerSubagent(agent.id, message);
			if (!response.success) return void toastError({ title: t("subagent.steer.failed"), error: response });
			setText(current => (current.trim() === message ? "" : current));
			toast({ variant: "success", message: t("subagent.steer.sent", { name }) });
		} catch (cause) {
			toastError({ title: t("subagent.steer.failed"), error: cause });
		} finally {
			setSending(false);
			fieldRef.current?.focus();
		}
	};

	const onKeyDown = (event: ReactKeyboardEvent<HTMLTextAreaElement>) => {
		if (isImeKeyEvent(event.nativeEvent)) return;
		if (event.key === "Escape") {
			if (text !== "") {
				event.preventDefault();
				event.stopPropagation();
				setText("");
			} else event.currentTarget.blur();
			return;
		}
		if (event.key !== "Enter" || event.shiftKey) return;
		if (enterNewline && !event.metaKey && !event.ctrlKey && !event.altKey) return;
		event.preventDefault();
		void send();
	};

	return (
		<form
			className="omp-subagent-steer w-full"
			data-subagent-steer
			onSubmit={event => {
				event.preventDefault();
				void send();
			}}
		>
			<div className="omp-composer-box flex items-end gap-1.5 rounded-(--sc-radius-xl) border border-(--sc-line) bg-(--sc-surface-input) py-1.5 pr-1.5 pl-3 shadow-(--sc-shadow-sm) transition-[border-color,box-shadow] duration-(--sc-duration-fast) ease-(--sc-ease-standard)">
				<textarea
					aria-busy={sending || undefined}
					aria-label={t("subagent.steer.label", { name })}
					className={cx(
						"omp-composer-input min-w-0 flex-1 resize-none self-center bg-transparent text-sc-lg break-keep text-(--sc-text) outline-none placeholder:text-(--sc-text-subtle) focus-visible:outline-none",
						FIELD_SIZING_SUPPORTED ? "min-h-6" : "max-h-40 min-h-6",
					)}
					data-sizing={FIELD_SIZING_SUPPORTED ? "content" : undefined}
					enterKeyHint={enterNewline ? "enter" : undefined}
					onChange={event => setText(event.target.value)}
					onKeyDown={onKeyDown}
					placeholder={t("subagent.steer.placeholder")}
					ref={fieldRef}
					rows={1}
					value={text}
				/>
				<IconButton
					className="omp-composer-action"
					disabled={text.trim() === ""}
					icon={<ArrowUp />}
					label={t("subagent.steer.send")}
					loading={sending}
					tooltip={false}
					type="submit"
					variant="primary"
				/>
			</div>
		</form>
	);
}

/** Stock steers only a running subagent this session owns; an advisor is read-only. */
export function isSteerableSubagent(agent: SubagentSnapshot): boolean {
	return isLiveSubagentStatus(agent.status) && agent.kind !== "advisor";
}

function SheetTranscript({ agent }: { agent: SubagentSnapshot }) {
	return <SubagentTranscript live={isLiveSubagentStatus(agent.status)} transcript={useSubagentTranscript(agent)} />;
}

export function SubagentTranscriptSheet({ agent, onClose }: { agent: SubagentSnapshot | null; onClose: () => void }) {
	const t = useT();
	return (
		<Sheet
			bodyClassName="flex flex-col p-0"
			footer={agent && isSteerableSubagent(agent) ? <SteerSubagentForm agent={agent} key={agent.id} /> : undefined}
			onClose={onClose}
			open={agent !== null}
			size="lg"
			title={agent ? subagentPrimaryLabel(agent) : ""}
		>
			<div className="mb-2 text-sc-sm text-(--sc-text-muted)">
				{agent ? `${agent.agent} · ${t(statusMeta(agent.status).labelKey)}` : undefined}
			</div>
			{agent && <SheetTranscript agent={agent} key={agent.id} />}
		</Sheet>
	);
}
