import { Folder, LockKeyhole } from "lucide-react";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { Button, Checkbox, InlineNotice, Modal } from "../common";
import { FolderList } from "./FolderList";

export interface ReviewRow {
	name: string;
	reason: "secret" | "regenerable" | "link" | "unsupportedName" | "collision";
}

const rowName = (row: ReviewRow) => row.name;

/** Mount with the native review id as key. Consent belongs to this review, never to a draft or a preference. */
export function FolderReview({
	title,
	target,
	summary,
	rows,
	close,
	apply,
}: {
	title: string;
	target: string;
	summary?: string;
	rows: ReviewRow[];
	close: () => void;
	apply: (selected: ReviewRow[]) => void;
}) {
	const t = useT();
	const [selected, setSelected] = useState(new Set<ReviewRow>());
	const [confirm, setConfirm] = useState(false);
	const [approved, setApproved] = useState(false);
	const consent = useRef<HTMLInputElement>(null);
	useLayoutEffect(() => {
		if (confirm) consent.current?.focus();
	}, [confirm]);
	const problems = useMemo(
		() => rows.some(row => row.reason === "unsupportedName" || row.reason === "collision"),
		[rows],
	);
	// Confirmation uses the order in the preview, independently of the order the boxes were checked.
	const choices = useMemo(() => rows.filter(row => selected.has(row)), [rows, selected]);
	const rescan = choices.some(row => row.reason === "regenerable");
	const secrets = useMemo(() => choices.filter(row => row.reason === "secret"), [choices]);
	const confirmSecrets = !rescan && secrets.length > 0;
	const back = () => {
		setConfirm(false);
		setApproved(false);
	};
	return (
		<Modal
			open
			onClose={close}
			title={t("folders.review")}
			size="md"
			footer={
				<>
					<Button variant="ghost" data-dialog-autofocus="always" onClick={confirm ? back : close}>
						{t(confirm ? "folders.back" : "common.cancel")}
					</Button>
					{!problems && (
						<Button
							variant="primary"
							disabled={confirm && !approved}
							onClick={() => {
								if (confirmSecrets && !confirm) setConfirm(true);
								else apply(rescan ? choices.filter(row => row.reason === "regenerable") : choices);
							}}
						>
							{t(
								rescan
									? "folders.reviewAgain"
									: confirmSecrets && !confirm
										? "folders.checkSecrets"
										: "folders.apply",
							)}
						</Button>
					)}
				</>
			}
		>
			<div className="space-y-3" data-folder-review="">
				<div className="flex flex-wrap items-start gap-2">
					<Folder aria-hidden className="mt-0.5 size-(--sc-icon-lg) shrink-0 text-(--sc-text-muted)" />
					<div className="min-w-32 flex-1 wrap-anywhere text-sc-sm">
						<div className="font-medium">
							<bdi>{title}</bdi>
						</div>
						<div className="text-(--sc-text-muted)">{t("folders.destination", { target })}</div>
					</div>
					{summary && <span className="text-sc-xs tabular-nums text-(--sc-text-muted)">{summary}</span>}
				</div>
				{confirm ? (
					<>
						<InlineNotice tone="warning" title={t("folders.sensitiveWarning")} live />
						<FolderList
							rows={secrets}
							name={rowName}
							render={row => (
								<li className="flex items-start gap-2 py-1.5 wrap-anywhere" key={row.name}>
									<LockKeyhole aria-hidden className="mt-0.5 size-(--sc-icon-sm) shrink-0" />
									<bdi>{row.name}</bdi>
								</li>
							)}
						/>
						<label className="flex items-start gap-2 text-sc-sm wrap-anywhere">
							<Checkbox
								ref={consent}
								checked={approved}
								onChange={event => setApproved(event.currentTarget.checked)}
							/>
							{t("folders.confirm", { count: secrets.length.toLocaleString(uiLocale()), target })}
						</label>
					</>
				) : (
					rows.length > 0 && (
						<>
							<div className="border-t border-(--sc-line) pt-3 text-sc-sm font-medium">
								{t(problems ? "folders.blocked" : "folders.excluded", {
									count: rows.length.toLocaleString(uiLocale()),
								})}
							</div>
							<FolderList
								rows={rows}
								name={rowName}
								render={row => {
									const pick = !problems && row.reason !== "link";
									const Row = pick ? "label" : "div";
									return (
										<li key={row.name + row.reason}>
											<Row className="flex flex-wrap items-center gap-x-2 gap-y-0.5 py-2">
												{pick && (
													<Checkbox
														aria-label={t("folders.include", {
															name: row.name,
															reason: t(`folders.${row.reason}`),
														})}
														checked={selected.has(row)}
														onChange={event => {
															const next = new Set(selected);
															if (event.currentTarget.checked) next.add(row);
															else next.delete(row);
															setSelected(next);
														}}
													/>
												)}
												<bdi className="min-w-28 flex-1 wrap-anywhere">{row.name}</bdi>
												<span
													className={
														row.reason === "secret" || problems
															? "text-sc-xs text-(--sc-warning)"
															: "text-sc-xs text-(--sc-text-muted)"
													}
												>
													{t(`folders.${row.reason}`)}
												</span>
											</Row>
										</li>
									);
								}}
							/>
						</>
					)
				)}
			</div>
		</Modal>
	);
}
