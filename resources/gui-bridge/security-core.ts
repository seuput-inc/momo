/**
 * The security dashboard's wire shapes (`src/shared/rpc-types.ts`) from stock's stored scans: the live session's
 * dashboard (security.ts) and a folder's stored scans read without a session (stock-helper/folder.ts) project them
 * the same way. No omp imports.
 */
import type { SecurityFinding, SecurityScanBundle } from "@oh-my-pi/pi-coding-agent/security/contracts";

export function projectFinding(finding: SecurityFinding) {
	const location = finding.occurrences[0]?.locations[0] ?? finding.evidence.find(item => item.location)?.location;
	return {
		id: finding.id,
		scanId: finding.scanId,
		title: finding.title,
		summary: finding.summary,
		severity: finding.severity.level,
		confidence: finding.confidence.level,
		...(location ? { path: location.path, line: location.startLine } : {}),
		disposition: finding.disposition.status,
		validation: finding.validation.status,
		...(finding.remediation ? { remediation: finding.remediation } : {}),
		evidence: finding.evidence.map(item => ({
			label: item.label,
			explanation: item.explanation,
			...(item.excerpt ? { excerpt: item.excerpt } : {}),
			...(item.location ? { path: item.location.path, line: item.location.startLine } : {}),
		})),
	};
}

export function projectScan(bundle: SecurityScanBundle) {
	const { scan } = bundle;
	return {
		id: scan.id,
		status: scan.status,
		createdAt: scan.createdAt,
		...(scan.completedAt ? { completedAt: scan.completedAt } : {}),
		producer: scan.producer.name,
		findingCount: bundle.findings.length,
		target: {
			kind: scan.target.kind,
			displayName: scan.target.displayName,
			...(scan.target.revision ? { revision: scan.target.revision } : {}),
			...(scan.target.baseRevision ? { baseRevision: scan.target.baseRevision } : {}),
			...(scan.target.headRevision ? { headRevision: scan.target.headRevision } : {}),
		},
	};
}
