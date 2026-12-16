import type { ReactNode } from "react";
import { useT } from "../../../lib/i18n";
import { Card } from "../../common";
import { DocumentImage, DocumentTable } from "./DocumentContent";
import type { HwpxBlock } from "./hwpx";
import { ParsedBinaryFile, ViewerEmpty } from "./viewer-chrome";

const loadHwpx = async (data: Uint8Array) => (await import("./hwpx")).readHwpx(data);

function blocksOf(blocks: HwpxBlock[]): ReactNode {
	return blocks.map((block, i) => {
		switch (block.kind) {
			case "paragraph":
				return (
					<p key={i} className="whitespace-pre-wrap wrap-anywhere">
						{block.text}
					</p>
				);
			case "image":
				return (
					<div className="text-center" key={i}>
						<DocumentImage image={block} alt={block.name} />
					</div>
				);
			default:
				return <DocumentTable key={i} rows={block.rows} cell={blocksOf} />;
		}
	});
}

export function HwpxView({ path, tabId }: { path: string; tabId: string | undefined }) {
	const t = useT();
	return (
		<ParsedBinaryFile path={path} tabId={tabId} parse={loadHwpx}>
			{blocks => (
				<div className="h-full overflow-auto p-3" data-viewer="hwpx">
					{blocks.length ? (
						<Card
							as="article"
							className="mx-auto flex max-w-3xl flex-col gap-3 px-[6%] py-6 text-sc-md leading-relaxed text-(--sc-text)"
							padding="none"
							surface="2"
						>
							{blocksOf(blocks)}
						</Card>
					) : (
						<ViewerEmpty>{t("fileViewer.hwpxEmpty")}</ViewerEmpty>
					)}
				</div>
			)}
		</ParsedBinaryFile>
	);
}
