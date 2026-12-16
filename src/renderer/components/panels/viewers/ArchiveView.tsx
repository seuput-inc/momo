import { File, Folder } from "lucide-react";
import { useRef, useState } from "react";
import { formatBytes, formatPercent, uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { revealAndFocus } from "../../../lib/reveal-focus";
import { Button } from "../../common";
import { ParsedBinaryFile } from "./viewer-chrome";

const ROW_BATCH = 250;

async function loadArchive(data: Uint8Array) {
	return (await import("./archive")).readArchive(data);
}

function Sizes({ original, packed }: { original: number; packed: number }) {
	return (
		<>
			<td>{formatBytes(original)}</td>
			<td>{formatBytes(packed)}</td>
			<td>{formatPercent(original ? (1 - packed / original) * 100 : null)}</td>
		</>
	);
}

function ArchiveDirectory({ entries, original, packed }: Awaited<ReturnType<typeof loadArchive>>) {
	const t = useT();
	const body = useRef<HTMLTableSectionElement>(null);
	const [limit, setLimit] = useState(ROW_BATCH);
	return (
		<div className="h-full overflow-auto" data-viewer="archive">
			<table className="w-full border-separate border-spacing-0 text-right text-sc-xs whitespace-nowrap text-(--sc-text) tabular-nums [&_td]:px-1.5 [&_th]:px-1.5 [&_th]:py-1.5">
				<thead className="sticky top-0 z-(--sc-z-sticky) bg-(--sc-surface-sidebar) [[data-sheet-panel]_&]:bg-(--sc-surface-popover) [&_th]:font-medium">
					<tr className="text-(--sc-text-muted)">
						<th className="min-w-28 text-left" scope="col">
							{t("fileViewer.archivePath")}
						</th>
						<th scope="col">{t("fileViewer.archiveSize")}</th>
						<th scope="col">{t("fileViewer.archivePacked")}</th>
						<th scope="col">{t("fileViewer.archiveRatio")}</th>
					</tr>
					<tr className="[&>*]:border-b [&>*]:border-(--sc-line)">
						<th className="text-left" scope="row">
							{t("fileViewer.archiveCount", { count: entries.length.toLocaleString(uiLocale()) })}
						</th>
						<Sizes original={original} packed={packed} />
					</tr>
				</thead>
				<tbody ref={body} className="[&_tr:hover]:bg-(--sc-hover) [&_tr>*]:border-b [&_tr>*]:border-(--sc-line)">
					{entries.slice(0, limit).map((entry, index) => {
						const Icon = entry.directory ? Folder : File;
						return (
							<tr key={index}>
								<th className="w-full text-left font-normal whitespace-normal" scope="row">
									<span className="flex items-start gap-1.5">
										<Icon
											aria-hidden
											className="mt-0.5 size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)"
										/>
										<bdi className="wrap-anywhere select-text">{entry.path}</bdi>
									</span>
								</th>
								{entry.directory ? <td colSpan={3} /> : <Sizes {...entry} />}
							</tr>
						);
					})}
				</tbody>
			</table>
			{limit < entries.length && (
				<Button
					className="m-2"
					onClick={event =>
						revealAndFocus(
							event.currentTarget,
							() => setLimit(limit + ROW_BATCH),
							() => body.current?.children[limit],
						)
					}
					variant="ghost"
				>
					{t("fileViewer.loadMore")}
				</Button>
			)}
		</div>
	);
}

export function ArchiveView({ path, tabId }: { path: string; tabId: string | undefined }) {
	return (
		<ParsedBinaryFile path={path} tabId={tabId} parse={loadArchive} fallbackKey="fileViewer.archiveFailed">
			{archive => <ArchiveDirectory {...archive} />}
		</ParsedBinaryFile>
	);
}
