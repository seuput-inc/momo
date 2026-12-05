/**
 * Render-error boundary for volatile surfaces (panels fed by free-form wire
 * data). Without it, a single bad payload unmounts the whole app — the
 * agents/diff-tab white screen. The fallback keeps the app alive, shows the
 * error, and offers a retry that remounts the subtree.
 */
import { Component, type ReactNode } from "react";
import { useT } from "../../lib/i18n";

interface PanelErrorBoundaryProps {
	children: ReactNode;
}

interface PanelErrorBoundaryState {
	error: Error | null;
}

function Fallback({ error, onRetry }: { error: Error; onRetry: () => void }) {
	const t = useT();
	return (
		<div data-panel-crashed className="flex h-full flex-col items-center justify-center gap-2 px-6 py-8 text-center">
			<span className="text-omp-md font-medium text-[var(--sc-danger)]">{t("errorBoundary.title")}</span>
			<span className="max-w-full break-words font-mono text-omp-xs leading-snug text-[var(--sc-text-subtle)]">
				{error.message}
			</span>
			<button
				type="button"
				onClick={onRetry}
				className="omp-pressable mt-1 rounded-(--sc-radius-lg) border border-[var(--sc-line)] px-3 py-1 text-omp-sm font-medium text-[var(--sc-text-muted)] hover:bg-[var(--sc-selected)] hover:text-[var(--sc-text)]"
			>
				{t("common.retry")}
			</button>
		</div>
	);
}

export class PanelErrorBoundary extends Component<PanelErrorBoundaryProps, PanelErrorBoundaryState> {
	state: PanelErrorBoundaryState = { error: null };

	static getDerivedStateFromError(error: Error): PanelErrorBoundaryState {
		return { error };
	}

	render(): ReactNode {
		if (this.state.error) {
			return <Fallback error={this.state.error} onRetry={() => this.setState({ error: null })} />;
		}
		return this.props.children;
	}
}
