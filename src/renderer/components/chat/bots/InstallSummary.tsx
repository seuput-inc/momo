import { useT } from "../../../lib/i18n";
import { asNonEmptyString, asRecord, asString } from "../../../lib/wire-value";
import { Badge } from "../../common";

export function parseObject(text: string) {
	try {
		return asRecord(JSON.parse(text));
	} catch {
		return undefined;
	}
}

function reviewOf(value: unknown) {
	const review = asRecord(value);
	const risk = review?.risk;
	if (!review || (risk !== "pass" && risk !== "warning" && risk !== "danger") || !Array.isArray(review.findings))
		return;
	const findings: { line: number; rule: string; text: string }[] = [];
	for (const entry of review.findings) {
		const finding = asRecord(entry);
		if (
			!finding ||
			typeof finding.line !== "number" ||
			typeof finding.rule !== "string" ||
			typeof finding.text !== "string"
		)
			return;
		findings.push({ line: finding.line, rule: finding.rule, text: finding.text });
	}
	return { risk, findings };
}

export function parseInstall(value?: Record<string, unknown>) {
	const kind = value?.kind;
	const name = asNonEmptyString(value?.name);
	if (!name || !value || (kind !== "skill" && kind !== "mcp" && kind !== "oauth")) return;
	const scope = value.scope;
	const transport = value.transport;
	return {
		kind,
		name,
		scope: scope === "global" || scope === "user" || scope === "project" || scope === "bot" ? scope : undefined,
		transport: transport === "http" || transport === "sse" || transport === "stdio" ? transport : undefined,
		source: asString(value.source),
		review: reviewOf(value.review),
	} as const;
}

export type Install = NonNullable<ReturnType<typeof parseInstall>>;

export function InstallSummary({ install }: { install: Install }) {
	const t = useT();
	const { name, source, scope, transport, review } = install;
	return (
		<div className="space-y-1 text-sc-sm wrap-anywhere">
			<div className="flex flex-wrap items-center gap-x-2 gap-y-1">
				<bdi className="font-semibold">{name}</bdi>
				{transport && <Badge variant="muted">{transport.toUpperCase()}</Badge>}
				{scope && <span className="text-(--sc-text-secondary)">{t(`extDialog.scope.${scope}`)}</span>}
			</div>
			{source && (
				<p className="font-mono text-sc-xs text-(--sc-text-secondary)">
					<bdi>{source}</bdi>
				</p>
			)}
			{install.kind === "mcp" && !review && <p className="text-(--sc-text-secondary)">{t("extDialog.noScan")}</p>}
			{review && (
				<>
					<div className="flex flex-wrap items-center gap-2">
						{t("tools.label.security_scan")}
						<Badge variant={review.risk === "pass" ? "success" : "warning"}>
							{t(`extDialog.scan.${review.risk}`)}
						</Badge>
					</div>
					{review.findings.map(item => (
						<p className="whitespace-pre-wrap" key={`${item.line}-${item.rule}-${item.text}`}>
							<span className="font-mono text-sc-xs text-(--sc-text-muted)">
								{item.rule} · {item.line}
							</span>{" "}
							{item.text}
						</p>
					))}
				</>
			)}
		</div>
	);
}
