import { Component, type ReactNode, useEffect, useState } from "react";
import { buildIssueUrl } from "../../../shared/feedback";
import { isChunkLoadError, useChunkFailureStore } from "../../lib/chunk-load";
import { translate } from "../../lib/i18n";
import { reloadPage } from "../../lib/page-reload";
import { webRuntime } from "../../web/runtime";

interface RootErrorBoundaryProps {
	children: ReactNode;
}

/** Opens a prefilled issue with the crash message; the user reviews and posts on GitHub. */
function reportOnGithub(error: Error): void {
	const omp = window.omp;
	if (!omp) return;
	void omp.system
		.info()
		.then(info =>
			omp.system.openExternal(
				buildIssueUrl({
					kind: "bug",
					title: `App crash: ${error.message.slice(0, 80)}`,
					description: "",
					environment: info,
					prefillError: `${error.message}\n${error.stack ?? ""}`.trim(),
				}),
			),
		)
		.catch(() => {});
}

/** A chunk-load failure on a paired web page (a desktop window loads its files locally and never meets one). */
function staleWebPage(error: unknown): boolean {
	return webRuntime() !== null && isChunkLoadError(error);
}

interface RootErrorBoundaryState {
	error: Error | null;
}

function RootErrorFallback({ error }: { error: Error }) {
	const [logPath, setLogPath] = useState<string | null>(null);

	useEffect(() => {
		window.omp?.runtime
			?.logPath()
			.then(setLogPath)
			.catch(() => {});
	}, []);

	return (
		<main className="flex h-full w-full items-center justify-center px-6 text-[var(--sc-text)]">
			<section className="w-full max-w-xl rounded-(--sc-radius-xl) border border-[var(--sc-line)] p-6 shadow-2xl">
				<div className="mb-4 h-1 w-12 rounded-full bg-[var(--sc-danger)]" />
				<h1 className="font-display text-lg font-semibold">{translate("appError.title")}</h1>
				<p className="mt-2 text-sm leading-relaxed text-[var(--sc-text-muted)]">
					{translate("appError.description")}
				</p>
				<pre className="mt-4 max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-(--sc-radius-xl) border border-[var(--sc-line)] bg-[var(--sc-surface-elevated)] p-3 font-mono text-omp-sm leading-relaxed text-[var(--sc-danger)]">
					{error.message}
				</pre>
				{logPath ? (
					<p className="mt-3 break-all font-mono text-omp-xs leading-relaxed text-[var(--sc-text-subtle)]">
						{translate("appError.logPath", { path: logPath })}
					</p>
				) : null}
				<div className="mt-5 flex items-center gap-2">
					<button
						type="button"
						onClick={() => reloadPage("error-boundary")}
						className="omp-pressable rounded-(--sc-radius-lg) bg-(--sc-accent) px-4 py-2 text-xs font-semibold text-(--sc-accent-fg) hover:brightness-110"
					>
						{translate("appError.reload")}
					</button>
					<button
						type="button"
						onClick={() => reportOnGithub(error)}
						className="omp-pressable rounded-(--sc-radius-lg) border border-(--sc-line) px-4 py-2 text-xs font-semibold text-(--sc-text-muted) hover:text-(--sc-text)"
					>
						{translate("appError.report")}
					</button>
				</div>
			</section>
		</main>
	);
}

export class RootErrorBoundary extends Component<RootErrorBoundaryProps, RootErrorBoundaryState> {
	state: RootErrorBoundaryState = { error: null };

	static getDerivedStateFromError(error: unknown): RootErrorBoundaryState {
		return { error: error instanceof Error ? error : new Error(String(error)) };
	}

	componentDidCatch(error: unknown): void {
		if (staleWebPage(error)) useChunkFailureStore.setState({ failed: true, appGone: true });
	}

	render(): ReactNode {
		const { error } = this.state;
		if (!error) return this.props.children;
		// A paired page older than the computer's update lost a chunk of its build: no bug and nothing to ask the user.
		// The page stays quiet until the update gate reloads it (web-boot.ts, lib/chunk-load.ts).
		if (staleWebPage(error)) return <main className="h-full w-full" data-app-stale="" />;
		return <RootErrorFallback error={error} />;
	}
}
