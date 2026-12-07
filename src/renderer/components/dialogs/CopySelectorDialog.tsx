import { Check, ClipboardCopy, ClipboardX } from "lucide-react";
import { type KeyboardEvent as ReactKeyboardEvent, useEffect, useMemo, useRef, useState } from "react";
import type { CopyTarget } from "../../../shared/rpc-types";
import { flattenCopyTargets } from "../../lib/copy-targets";
import { copyText } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, EmptyState, ListRow, Modal, SectionLabel } from "../common";
import { PickerBodyState, requireRpc, useSidecarLoader } from "./picker-shell";

export function CopySelectorDialog() {
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarReady = useSessionStore(s => s.status) === "ready";
	const open = useUiStore(s => s.copySelectorOpen);
	const close = useUiStore(s => s.closeCopySelector);
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const [copied, setCopied] = useState(false);
	const listRef = useRef<HTMLDivElement>(null);

	const {
		data: targets,
		loading,
		error,
	} = useSidecarLoader<CopyTarget[]>({
		open,
		ready: sidecarReady,
		initialLoading: true,
		notConnectedMessage: t("common.notConnected"),
		failMessage: t("copySelector.loadFailed"),
		onOpen: () => {
			setSelectedId(null);
			setCopied(false);
		},
		load: async () => {
			const next = requireRpc<{ targets?: CopyTarget[] } | undefined>(await tabRpc.getCopyTargets())?.targets ?? [];
			setSelectedId(flattenCopyTargets(next)[0]?.target.id ?? null);
			return next;
		},
	});

	const flat = useMemo(() => flattenCopyTargets(targets ?? []), [targets]);
	const selectedIndex = Math.max(
		0,
		flat.findIndex(item => item.target.id === selectedId),
	);
	const selected = flat[selectedIndex]?.target;

	useEffect(() => {
		const row = listRef.current?.querySelector<HTMLElement>(`[data-copy-index="${selectedIndex}"]`);
		row?.scrollIntoView?.({ block: "nearest" });
		if (row && listRef.current?.contains(document.activeElement) && document.activeElement !== row) row.focus();
	}, [selectedIndex]);

	const copyTarget = async (target: CopyTarget | undefined): Promise<void> => {
		if (target?.content === undefined) return;
		if (!(await copyText(target.content))) return void toast({ variant: "error", message: t("copySelector.failed") });
		setCopied(true);
		toast({ variant: "success", message: target.copyMessage ?? t("copySelector.copied") });
		window.setTimeout(() => close(), 250);
	};

	const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
		if (isImeKeyEvent(event) || flat.length === 0) return;
		if (event.key === "ArrowDown" || event.key === "ArrowUp") {
			event.preventDefault();
			const delta = event.key === "ArrowDown" ? 1 : -1;
			setSelectedId(flat[(selectedIndex + delta + flat.length) % flat.length]?.target.id ?? null);
		} else if (event.key === "Enter") {
			event.preventDefault();
			void copyTarget(selected);
		}
	};

	const nothing = !error && !loading && flat.length === 0;

	return (
		<Modal
			bodyClassName="p-0"
			footer={
				nothing ? undefined : (
					<Button
						disabled={selected?.content === undefined}
						icon={copied ? <Check /> : <ClipboardCopy />}
						onClick={() => void copyTarget(selected)}
						size="sm"
						variant="primary"
					>
						{copied ? t("copySelector.copied") : t("copySelector.copy")}
					</Button>
				)
			}
			onClose={close}
			open={open}
			size="lg"
			title={t("copySelector.title")}
		>
			{nothing ? (
				<EmptyState icon={<ClipboardX />} size="sm" title={t("copySelector.empty")} />
			) : (
				<div
					className="grid h-[62vh] min-h-0 grid-cols-[minmax(0,0.9fr)_minmax(0,1.3fr)] max-sm:grid-cols-1 max-sm:grid-rows-2"
					onKeyDown={onKeyDown}
				>
					<div
						className="min-h-0 overflow-y-auto border-r border-(--sc-line) p-2 max-sm:border-r-0 max-sm:border-b"
						ref={listRef}
					>
						<PickerBodyState
							error={error}
							errorClassName="p-4"
							loading={loading}
							loadingLabel={t("copySelector.loading")}
						>
							{flat.map((item, index) => (
								<ListRow
									buttonProps={{ "data-copy-index": index, onDoubleClick: () => void copyTarget(item.target) }}
									key={item.target.id}
									meta={item.target.hint}
									onClick={() => setSelectedId(item.target.id)}
									rowProps={{
										style: { paddingLeft: `calc(var(--sc-space-2) + ${item.depth} * var(--sc-space-4))` },
									}}
									selected={index === selectedIndex}
									title={item.target.label}
								/>
							))}
						</PickerBodyState>
					</div>
					<div className="flex min-h-0 flex-col">
						<div className="min-h-0 flex-1 overflow-auto p-4">
							<SectionLabel className="mb-2">{t("copySelector.preview")}</SectionLabel>
							<pre className="whitespace-pre-wrap break-words font-mono text-sc-sm leading-relaxed text-(--sc-text)">
								{selected?.preview ?? ""}
							</pre>
						</div>
					</div>
				</div>
			)}
		</Modal>
	);
}
