import { Check, Download, ShieldCheck } from "lucide-react";
import { useState } from "react";
import type { CatalogEntry, SkillHubCall, SkillInventory, SkillReview, SkillSource } from "../../../shared/skills-hub";
import { errorDetail } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { useSkillLabels } from "../../locales/skills-hub";
import { toast } from "../../stores/toast";
import { Badge, Button, Card, Collapse, DisclosureButton, EmptyState, Input, SearchField, Select } from "../common";

type Assessment = { source: string; candidate: SkillReview };

function Review({ candidate }: { candidate: SkillReview }) {
	const l = useSkillLabels();
	const {
		review: { risk, findings },
		name,
		content,
	} = candidate;
	const [open, setOpen] = useState(false);
	return (
		<div className="flex min-w-0 flex-col gap-2" data-skill-review={risk}>
			<div className="flex flex-wrap items-center gap-2 text-sc-sm">
				<strong className="min-w-0 wrap-anywhere">{name}</strong>
				<Badge variant={risk === "danger" ? "error" : risk === "warning" ? "warning" : "success"}>
					<ShieldCheck />
					{l[risk]}
				</Badge>
			</div>
			{findings.map(f => (
				<div key={f.line} className="flex min-w-0 flex-col gap-1">
					<div className="flex items-center gap-2 text-sc-xs">
						<Badge variant={f.risk === "danger" ? "error" : "warning"}>{l[f.rule]}</Badge>
						{l.line} {f.line}
					</div>
					<code className="wrap-anywhere whitespace-pre-wrap text-sc-xs text-(--sc-text-secondary)">{f.text}</code>
				</div>
			))}
			<DisclosureButton className="min-h-9 text-sc-sm" open={open} onToggle={() => setOpen(!open)}>
				{l.file} · {l.preview}
			</DisclosureButton>
			<Collapse open={open}>
				<pre className="max-h-72 overflow-y-auto wrap-anywhere whitespace-pre-wrap text-sc-xs">{content}</pre>
			</Collapse>
		</div>
	);
}

export function SkillCatalog({
	external,
	initialSource = "",
	inventory,
	ask,
	query,
	refresh,
	hasProject,
}: {
	external: boolean;
	initialSource?: string;
	inventory: SkillInventory;
	ask: SkillHubCall;
	query: string;
	refresh: () => Promise<void>;
	hasProject: boolean;
}) {
	const t = useT();
	const l = useSkillLabels();
	const [source, setSource] = useState(initialSource);
	const [destination, setDestination] = useState("global");
	const [search, setSearch] = useState("");
	const [category, setCategory] = useState("all");
	const [group, setGroup] = useState("all");
	const [preview, setPreview] = useState<Assessment | null>(null);
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState("");
	const target: SkillSource =
		destination === "global" || destination === "project"
			? { scope: destination }
			: { scope: "bot", bot: destination.slice(4) };
	const installed = (name: string) =>
		inventory.skills.find(
			skill => skill.name === name && skill.scope === target.scope && (skill.bot ?? null) === (target.bot ?? null),
		);
	const run = async (origin: string, install: boolean, scan?: SkillReview, entry?: CatalogEntry) => {
		setBusy(true);
		setError("");
		try {
			if (!scan) setPreview(null);
			const candidate = scan ?? (await ask({ action: "scan", source: origin }));
			if (entry && candidate.name !== entry.name) throw new Error(t("settings.skills.loadFailed"));
			setPreview({ source: origin, candidate });
			if (
				!install ||
				candidate.review.risk === "danger" ||
				(!scan && (candidate.review.risk === "warning" || installed(candidate.name)))
			)
				return;
			const existing = installed(candidate.name);
			await ask({
				...target,
				action: "install",
				source: origin,
				digest: candidate.digest,
				expected: existing?.digest,
				acceptWarning: !!scan,
			});
			setPreview(null);
			toast({ variant: "success", message: existing ? l.updated : l.installedOk });
			await refresh();
		} catch (cause) {
			setError(errorDetail(cause));
		} finally {
			setBusy(false);
		}
	};
	const entries = inventory.catalog.filter(
		e =>
			(category === "all" || category === e.category) &&
			(group === "all" || group === e.group) &&
			[query, search].every(q =>
				[e.name, e.source, l[e.category], l[e.group]].join(" ").toLowerCase().includes(q.trim().toLowerCase()),
			),
	);
	const review = preview && (
		<Card className="flex min-w-0 flex-col gap-2" padding="sm">
			<Review candidate={preview.candidate} />
			<div className="flex flex-wrap justify-end gap-2">
				<Button variant="ghost" disabled={busy} onClick={() => setPreview(null)}>
					{t("common.cancel")}
				</Button>
				{preview.candidate.review.risk !== "danger" && (
					<Button
						variant="primary"
						disabled={busy}
						onClick={() => void run(preview.source, true, preview.candidate)}
					>
						{preview.candidate.review.risk === "warning"
							? l.confirmWarning
							: installed(preview.candidate.name)
								? l.update
								: l.install}
					</Button>
				)}
			</div>
		</Card>
	);
	return (
		<div className="flex min-w-0 flex-col gap-3">
			<div className="flex flex-wrap items-center gap-2">
				{!external && (
					<div className="min-w-0 basis-44 grow">
						<SearchField label={l.search} placeholder={l.search} value={search} onValueChange={setSearch} />
					</div>
				)}
				<div className="min-w-0 max-w-full">
					<Select
						aria-label={l.destination}
						disabled={busy}
						value={destination}
						onChange={e => {
							setPreview(null);
							setDestination(e.target.value);
						}}
						options={[
							{ value: "global", label: l.global },
							...(hasProject ? [{ value: "project", label: l.project }] : []),
							...inventory.bots.map(b => ({ value: `bot:${b.id}`, label: `${l.bot} · ${b.name}` })),
						]}
					/>
				</div>
				{!external && (
					<>
						<Select
							aria-label={l.catalog}
							value={group}
							onChange={e => setGroup(e.target.value)}
							options={(["all", "recommended", "official", "community"] as const).map(k => ({
								value: k,
								label: l[k],
							}))}
						/>
						<Select
							aria-label={l.category}
							value={category}
							onChange={e => setCategory(e.target.value)}
							options={[
								{ value: "all", label: l.category },
								...(["design", "quality", "tools"] as const).map(k => ({ value: k, label: l[k] })),
							]}
						/>
					</>
				)}
			</div>
			{external && (
				<form
					className="flex min-w-0 items-center gap-2"
					onSubmit={e => {
						e.preventDefault();
						if (source.trim() && !busy) void run(source.trim(), false);
					}}
				>
					<div className="min-w-0 flex-1">
						<Input
							aria-label={l.source}
							placeholder={l.source}
							value={source}
							disabled={busy}
							onChange={e => {
								setSource(e.target.value);
								setPreview(null);
								setError("");
							}}
							spellCheck={false}
						/>
					</div>
					<Button icon={<ShieldCheck />} disabled={!source.trim() || busy} type="submit" variant="primary">
						{l.scan}
					</Button>
				</form>
			)}
			{error && (
				<div role="alert" className="wrap-anywhere text-sc-sm text-(--sc-text-muted)">
					{error}
				</div>
			)}
			{review}
			{!external &&
				(entries.length ? (
					<ul className="divide-y divide-(--sc-line)">
						{entries.map(entry => {
							const active = !!installed(entry.name);
							return (
								<li key={entry.name} className="flex min-w-0 items-center gap-2 py-2">
									<div className="flex min-w-0 flex-1 flex-col gap-1">
										<strong className="wrap-anywhere text-sc-sm">{entry.name}</strong>
										<div className="flex flex-wrap items-center gap-1.5 text-sc-xs text-(--sc-text-muted)">
											<Badge variant={entry.group === "recommended" ? "accent" : "default"}>
												{l[entry.group]}
											</Badge>
											{l[entry.category]} · {new URL(entry.source).pathname.split("/")[1]}
											{active && (
												<Badge variant="success">
													<Check />
													{l.installed}
												</Badge>
											)}
										</div>
									</div>
									<div className="flex shrink-0 flex-wrap items-center gap-1">
										<Button
											size="sm"
											disabled={busy}
											variant="ghost"
											onClick={() => void run(entry.source, false, undefined, entry)}
										>
											{l.preview}
										</Button>
										<Button
											size="sm"
											disabled={busy}
											icon={<Download />}
											onClick={() => void run(entry.source, true, undefined, entry)}
										>
											{active ? l.update : l.install}
										</Button>
									</div>
								</li>
							);
						})}
					</ul>
				) : (
					<EmptyState size="row" title={t("settings.skills.empty")} />
				))}
		</div>
	);
}
