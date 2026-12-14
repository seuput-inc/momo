export interface TestBinary {
	name: string;
	manifestPath: string;
	executable: string;
}
export declare const MAX_BATCH_CHARS: number;
export declare const DEFAULT_PARALLEL_BINARIES: number;
export declare const HEAVY_FIRST_CRATES: string[];
export declare function parseShardSpec(spec: string | undefined): { shard: number; total: number };
export declare function discoverTestBinaries(cargoJsonStdout: string, seen?: Set<string>): TestBinary[];
export declare function workspaceLibManifests(metadataJson: string): string[];
export declare function missingLibBinaries(libManifests: string[], targets: TestBinary[]): string[];
export declare function parseTestList(stdout: string): string[];
export declare function selectShard<T>(tests: T[], shard: number, total: number): T[];
export declare function batchNames(names: string[], maxChars?: number): string[][];
export declare function invocationBatches(names: string[], total: number, maxChars?: number): string[][];
export declare function orderPlans<T extends { target: Pick<TestBinary, "name" | "manifestPath">; tests: string[] }>(
	plans: T[],
): T[];
export declare function schedulePlans<T extends { target: Pick<TestBinary, "name" | "manifestPath">; tests: string[] }>(
	plans: AsyncIterable<T>,
	platform: NodeJS.Platform,
): AsyncGenerator<T>;
export declare function runPool<T>(
	tasks: (() => Promise<T>)[] | AsyncIterable<() => Promise<T>>,
	limit: number,
): Promise<T[]>;
