/** A row's words: the title with its details after it, on one line where they fit and under it where they do not. */
export function RowText({ title, detail }: { title: string; detail?: string }) {
	return (
		<span className="omp-home-row-text">
			<span data-home-row-title>{title}</span>
			{detail && (
				<>
					{" "}
					<span className="text-sc-xs text-(--sc-text-muted)" data-home-row-detail>
						{detail}
					</span>
				</>
			)}
		</span>
	);
}
