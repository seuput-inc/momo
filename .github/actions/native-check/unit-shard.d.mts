import type { ChildProcessWithoutNullStreams } from "node:child_process";

export interface TestBinary {
	name: string;
	manifestPath: string;
	executable: string;
	/** The target's kinds (`lib`, `bin`, `test`, ...): a lib's unit tests or another target's harness. */
	kinds: string[];
}
export interface WorkspaceLib {
	id: string;
	name: string;
	manifestPath: string;
	srcPath: string;
}
export interface CrateFilter {
	exclude: boolean;
	names: string[];
}
export declare const MAX_BATCH_CHARS: number;
export declare const DEFAULT_PARALLEL_BINARIES: number;
export declare const HEAVY_FIRST_CRATES: string[];
export declare function parseShardSpec(spec: string | undefined): { shard: number; total: number };
export declare function discoverTestBinaries(cargoJsonStdout: string, seen?: Set<string>): TestBinary[];
export declare function isLibKind(kind: string): boolean;
export declare function workspaceLibTargets(metadataJson: string): WorkspaceLib[];
export declare function workspaceLibManifests(metadataJson: string): string[];
export declare const STAND_IN_TEST: string;
export declare const STAND_IN_SOURCE: string;
export declare function parseCrateFilter(spec: string | undefined): CrateFilter | null;
export declare function includesCrate(filter: CrateFilter | null, name: string): boolean;
export declare function crateFilterCoverage(filters: (CrateFilter | null)[]): { name: string; legs: number }[];
export declare function unitTestLegs(
	legs: { checks: string; shard?: string; unitCrates?: string }[],
): (CrateFilter | null)[];
export declare function standInPlan(
	metadataJson: string,
	filter: CrateFilter,
	options: { libs: boolean },
): { run: WorkspaceLib[]; stubTests: WorkspaceLib[]; stubLibs: WorkspaceLib[] };
export declare function compressorUsage(
	vmStat: string,
): { bytes: number; compressions: number; decompressions: number } | null;
export declare function buildWrapper(dir: string, compiler?: string): string;
export declare function standInList(libs: Pick<WorkspaceLib, "srcPath">[]): string;
export declare function missingLibBinaries(libManifests: string[], targets: TestBinary[]): string[];
export declare function parseTestList(stdout: string): string[];
export declare function selectShard<T>(tests: T[], shard: number, total: number): T[];
export declare function batchNames(names: string[], maxChars?: number): string[][];
export declare function invocationBatches(names: string[], total: number, maxChars?: number): string[][];
export declare const WINDOWS_AGENTCTL_PARTS: Readonly<Record<string, number>>;
interface TestList {
	tests: string[];
	complete: boolean;
}
export declare function windowsAgentctlGroups(listed: TestList): Map<string, string[]>;
export declare function stageAgentctl(source: string, listed: TestList, dir: string, output: string): Promise<void>;
export declare function unitBuildCommand(
	selection: string[],
	env: NodeJS.ProcessEnv,
): { args: string[]; env: NodeJS.ProcessEnv };
export declare function canSplitAgentctl(
	platform: NodeJS.Platform,
	unitCrates: string | undefined,
	withIntegration: boolean,
	total: number,
): boolean;
interface TestPlan {
	target: TestBinary;
	tests: string[];
	mine: string[];
	batches: string[][];
	beforePool?: boolean;
}
export declare function executionPlans(
	target: TestBinary,
	tests: string[],
	mine: string[],
	total: number,
	lanes: number,
	platform?: NodeJS.Platform,
): TestPlan[];
export declare function runPlans(
	plans: TestPlan[] | AsyncIterable<TestPlan>,
	limit: number,
	run: (plan: TestPlan) => Promise<boolean>,
): Promise<boolean[]>;
export declare function orderPlans<T extends { target: Pick<TestBinary, "name" | "manifestPath">; tests: string[] }>(
	plans: T[],
): T[];
export declare function schedulePlans<T extends { target: Pick<TestBinary, "name" | "manifestPath">; tests: string[] }>(
	plans: AsyncIterable<T>,
	platform: NodeJS.Platform,
	releaseUnits?: string,
): AsyncGenerator<T>;
export declare function runPool<T>(
	tasks: (() => Promise<T>)[] | AsyncIterable<() => Promise<T>>,
	limit: number,
): Promise<T[]>;
export declare function watchBatch(
	child: Pick<ChildProcessWithoutNullStreams, "stdout" | "stderr" | "once">,
	crate: string,
	names: string[],
	log?: (line: string) => void,
	exact?: boolean,
): Promise<number>;
