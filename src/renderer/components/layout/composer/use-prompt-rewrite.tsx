import { WandSparkles } from "lucide-react";
import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { commandPrefix, SUGGEST_DEBOUNCE_MS } from "../../../../../resources/gui-bridge/modes/next-prompt-core";
import { isUtf8Mojibake } from "../../../../../resources/gui-bridge/mojibake";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { Banner, Button } from "../../common";
import { keepFocus } from "./keep-focus";
import type { ComposerFieldHandle } from "./use-composer-field";
import { useStableCallback } from "./use-stable-callback";

type Preview = { type: "pending" | "unavailable" | "unchanged" } | { type: "ready"; text: string };

function prose(text: string) {
	return text.trim() !== "" && !commandPrefix(text.trimStart()) && !text.includes("[Paste #");
}

/** An accidental double paste of a prose request can be fixed locally.
 * Keep lists, indentation, code, quoted text and blank lines intact. */
function removeRepeatedRequests(text: string): string | undefined {
	const lines = text.split("\n");
	if (!lines.every(line => /^[\p{L}][\p{L}\p{N} ,.!?。！？]+$/u.test(line))) return;
	const kept = lines.filter((line, index) => line.length < 6 || line !== lines[index - 1]);
	return kept.length === lines.length ? undefined : kept.join("\n");
}

/** Only the wand asks a model. The preview belongs to this exact draft in
 * this tab. No RPC completion ever writes into the person's field. */
export function usePromptRewrite({
	text,
	owner,
	enabled,
	automatic,
	dropInline,
	textareaRef,
	placeDraft,
}: {
	text: string;
	owner: string;
	enabled: boolean;
	automatic: boolean;
	dropInline(): void;
} & Pick<ComposerFieldHandle, "textareaRef" | "placeDraft">) {
	const rpc = useTabRpc();
	const t = useT();
	const [preview, setPreview] = useState<Preview | null>(null);
	const pending = useRef<string | null>(null);
	const eligible = enabled && text.length <= 4000 && prose(text);
	const cancel = useCallback(() => {
		const requestId = pending.current;
		pending.current = null;
		if (requestId) void rpc.command({ type: "cancel_prompt_rewrite", requestId }).catch(() => {});
	}, [rpc]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: ownership and draft changes invalidate even equal-looking previews
	useLayoutEffect(() => {
		setPreview(null);
		if (!eligible || !automatic || !text.includes("\n")) return cancel;
		const timer = setTimeout(() => {
			if (pending.current) return;
			const cleaned = removeRepeatedRequests(text);
			if (cleaned) setPreview(current => current ?? { type: "ready", text: cleaned });
		}, SUGGEST_DEBOUNCE_MS);
		return () => {
			clearTimeout(timer);
			cancel();
		};
	}, [owner, text, eligible, automatic, cancel]);

	const start = useStableCallback(() => {
		if (!eligible || preview || pending.current || textareaRef.current?.value !== text) return;
		dropInline();
		const requestId = `rewrite-${Date.now()}-${Math.random().toString(36).slice(2)}`;
		pending.current = requestId;
		setPreview({ type: "pending" });
		const finish = (answer: unknown) => {
			if (pending.current !== requestId) return;
			pending.current = null;
			if (typeof answer !== "string" || answer.length > 6000 || !prose(answer) || isUtf8Mojibake(answer)) {
				setPreview({ type: "unavailable" });
			} else if (answer.trim() === text.trim()) {
				setPreview({ type: "unchanged" });
			} else {
				setPreview({ type: "ready", text: answer.trim() });
			}
		};
		void rpc.command({ type: "rewrite_prompt", requestId, draft: text }, 25_000).then(
			result => finish(result.success ? (result.data as { text?: unknown } | undefined)?.text : null),
			() => finish(null),
		);
	});

	const dismiss = () => {
		cancel();
		setPreview(null);
		textareaRef.current?.focus();
	};
	const apply = () => {
		if (preview?.type !== "ready" || textareaRef.current?.value !== text) return;
		dismiss();
		placeDraft(preview.text, preview.text.length);
	};
	return {
		start: eligible ? start : undefined,
		banner: preview && (
			<Banner
				className="m-2 mb-0"
				data-rewrite-preview={preview.type}
				variant="neutral"
				icon={<WandSparkles />}
				live
				title={t(`input.rewrite.${preview.type}`)}
				actions={
					<>
						{preview.type === "ready" && (
							<Button {...keepFocus} data-rewrite-apply onClick={apply} size="sm" variant="primary">
								{t("common.apply")}
							</Button>
						)}
						<Button {...keepFocus} data-rewrite-dismiss onClick={dismiss} size="sm">
							{t(preview.type === "pending" ? "common.cancel" : "common.close")}
						</Button>
					</>
				}
			>
				{preview.type === "ready" && (
					<div className="max-h-[18vh] overflow-y-auto whitespace-pre-wrap [overflow-wrap:anywhere]">
						{preview.text}
					</div>
				)}
			</Banner>
		),
	};
}
