import { X } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import type { IpcBenchmarkModelReport, IpcBenchmarkProfile, IpcBenchmarkRunResult } from "../../../shared/ipc-types";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { cx, formatUsd } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useModelStore } from "../../stores/model";
import { useFocusedTabDevice } from "../../stores/remote";
import { Button, Card, ErrorDetail, FieldLabel, Input, Modal, Select } from "../common";
import { ModelLabel } from "../settings/ModelLabel";
import { ModelValueSelect } from "../settings/ModelValueSelect";
import { compactModelLabels, modelRefOf } from "../settings/providers/provider-marks";

const formatMetric = (value: number, suffix = "") =>
	Number.isFinite(value) ? `${value.toFixed(value >= 100 ? 0 : 1)}${suffix}` : "—";
const resultError = (report: IpcBenchmarkModelReport) => report.results.find(r => !r.ok)?.error ?? "—";
const inRange = (n: number, min: number, max: number) => Number.isInteger(n) && n >= min && n <= max;

export function BenchmarkDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
	const t = useT();
	const activeModel = useModelStore(s => s.model);
	const device = useFocusedTabDevice();
	const runDevice = useRef<string | undefined>(undefined);
	const [models, setModels] = useState("");
	const [profile, setProfile] = useState<IpcBenchmarkProfile>("mix");
	const [runs, setRuns] = useState(3);
	const [parallel, setParallel] = useState(2);
	const [running, setRunning] = useState(false);
	const [error, setError] = useState<InlineFailure | null>(null);
	const [stderr, setStderr] = useState<string | null>(null);
	const [result, setResult] = useState<IpcBenchmarkRunResult | null>(null);
	const modelsId = useId();

	useEffect(() => {
		if (open && !models && activeModel) setModels(`${activeModel.provider}/${activeModel.id}`);
	}, [activeModel, models, open]);

	const selectors = [
		...new Set(
			models
				.split(/[\s,]+/)
				.map(v => v.trim())
				.filter(Boolean),
		),
	];
	const valid =
		selectors.length > 0 &&
		selectors.length <= 8 &&
		selectors.every(v => v.length <= 200 && !v.startsWith("-")) &&
		inRange(runs, 1, 20) &&
		inRange(parallel, 1, 8);

	const abort = () =>
		void window.omp.bench
			.abort(runDevice.current)
			.catch(cause => setError(inlineFailure(cause, t("benchmark.abortFailed"))));

	const run = async () => {
		if (running || !valid) return;
		setRunning(true);
		setError(null);
		setStderr(null);
		try {
			runDevice.current = device;
			const next = await window.omp.bench.run({ models: selectors, profile, runs, parallel }, device);
			setStderr(next.stderr?.trim() || null);
			if (next.success) setResult(next);
			else setError(inlineFailure(next, t("benchmark.failed")));
		} catch (cause) {
			setError(inlineFailure(cause, t("benchmark.failed")));
		} finally {
			setRunning(false);
		}
	};

	const reportLabels = compactModelLabels(
		result?.success ? result.summary.models.map(r => modelRefOf(r.selector, r.model)) : [],
	);

	return (
		<Modal
			footer={
				<>
					{running && (
						<Button onClick={abort} variant="danger">
							{t("common.cancel")}
						</Button>
					)}
					<Button disabled={!valid || running} loading={running} onClick={() => void run()} variant="primary">
						{t("benchmark.run")}
					</Button>
				</>
			}
			onClose={() => !running && onClose()}
			open={open}
			size="lg"
			title={t("benchmark.title")}
		>
			<div className="space-y-4">
				<p className="text-sc-sm text-(--sc-text-muted)">{t("benchmark.description")}</p>
				<div className="grid grid-cols-[minmax(0,1fr)_9rem_5.5rem_5.5rem] gap-3 max-md:grid-cols-2 max-sm:grid-cols-1">
					<div>
						<FieldLabel htmlFor={modelsId}>{t("benchmark.models")}</FieldLabel>
						<div className="space-y-2" data-benchmark-models>
							<ModelValueSelect
								disabled={running || selectors.length >= 8}
								id={modelsId}
								kind="model"
								onCommit={value => value && setModels([...new Set([...selectors, value])].join(", "))}
								placeholder={t("benchmark.addModel")}
								value=""
							/>
							<div className="flex flex-wrap gap-1" data-benchmark-chips>
								{selectors.map(selector => (
									<Button
										aria-label={t("benchmark.removeModel", { model: selector })}
										className="max-w-full"
										disabled={running}
										key={selector}
										onClick={() => setModels(selectors.filter(v => v !== selector).join(", "))}
										size="sm"
										trailingIcon={<X aria-hidden />}
									>
										<span className="truncate">{selector}</span>
									</Button>
								))}
							</div>
						</div>
					</div>
					<Select
						disabled={running}
						label={t("benchmark.profile")}
						onChange={e => setProfile(e.target.value as IpcBenchmarkProfile)}
						options={(["mix", "chat", "prefill", "generation"] as const).map(value => ({
							value,
							label: t(`benchmark.profile.${value}`),
						}))}
						value={profile}
					/>
					<Input
						disabled={running}
						label={t("benchmark.runs")}
						max={20}
						min={1}
						onChange={e => setRuns(Number(e.target.value))}
						type="number"
						value={runs}
					/>
					<Input
						disabled={running}
						label={t("benchmark.parallel")}
						max={8}
						min={1}
						onChange={e => setParallel(Number(e.target.value))}
						type="number"
						value={parallel}
					/>
				</div>
				<p className="text-sc-sm text-(--sc-text-muted)">
					{t("benchmark.requestScale", {
						count: selectors.length * (Number.isInteger(runs) && runs > 0 ? runs : 0),
					})}
				</p>
				{(error ?? stderr) && (
					<div
						className={cx(
							"rounded-(--sc-radius-md) border p-3 text-sc-sm",
							error
								? "border-(--sc-danger) bg-(--sc-danger-soft) text-(--sc-danger-on-soft)"
								: "border-(--sc-line) text-(--sc-text-muted)",
						)}
						role={error ? "alert" : "status"}
					>
						{error && (
							<div>
								{error.message}
								<ErrorDetail className="mt-0.5" error={error.cause} />
							</div>
						)}
						{stderr && (
							<pre
								className={cx(
									"max-h-40 overflow-y-auto whitespace-pre-wrap break-words font-mono text-sc-xs",
									error && "mt-2",
								)}
							>
								{stderr}
							</pre>
						)}
					</div>
				)}
				{result?.success && (
					<Card className="overflow-x-auto" padding="none">
						<table className="w-full text-left text-sc-xs">
							<thead className="text-(--sc-text-muted)">
								<tr className="border-b border-(--sc-line)">
									{["model", "success", "ttft", "prefill", "decode", "throughput", "cost"].map(key => (
										<th className="px-3 py-2 font-medium" key={key}>
											{t(`benchmark.col.${key}`)}
										</th>
									))}
								</tr>
							</thead>
							<tbody className="divide-y divide-(--sc-line) tabular-nums">
								{result.summary.models.map(report => {
									const s = report.stats;
									const cells = [
										`${report.results.filter(item => item.ok).length}/${report.results.length}`,
										s ? formatMetric(s.ttftMs.p50, " ms") : "—",
										s ? formatMetric(s.prefillTps.p50, " tok/s") : "—",
										s ? formatMetric(s.generationTps.p50, " tok/s") : "—",
										s ? formatMetric(s.tokensPerSecond.p50, " tok/s") : "—",
										s ? formatUsd(s.cost) : "—",
									];
									return (
										<tr key={report.selector} title={s ? undefined : resultError(report)}>
											<td className="px-3 py-2 text-(--sc-text)">
												<span title={`${report.model} · ${report.selector}`}>
													<ModelLabel
														label={reportLabels.get(report.selector) ?? { name: report.model }}
														provider={modelRefOf(report.selector).provider}
													/>
												</span>
												{report.results.some(item => !item.ok) && (
													<ErrorDetail
														className="mt-1 max-w-64 whitespace-pre-wrap"
														error={resultError(report)}
													/>
												)}
											</td>
											{cells.map((cell, i) => (
												<td className="px-3 py-2" key={i}>
													{cell}
												</td>
											))}
										</tr>
									);
								})}
							</tbody>
						</table>
					</Card>
				)}
			</div>
		</Modal>
	);
}
