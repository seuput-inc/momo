import { availableParallelism } from "node:os";
import { configDefaults, defineConfig } from "vitest/config";
import { claimRunTemp } from "./scripts/run-temp";
import { CostSequencer } from "./scripts/vitest-sequencer";
import { workerBudget } from "./scripts/worker-budget";
import { dropGitSelectors } from "./src/shared/git-env";

// Tests make temp repositories with `git init` and `git config`: under `git bisect run` or a hook those would
// rewrite this checkout (src/shared/git-env.ts).
dropGitSelectors();
// Before any worker starts, so every test process and thread inherits it: the run's temp files (every `mkdtemp` a test
// never removes, what fakes and real omps write) go in one folder of its own, removed when this runner exits
// (scripts/run-temp.ts).
claimRunTemp();

const RENDERER = "src/renderer/**/*.{test,spec}.?(c|m)[jt]s?(x)";

export default defineConfig({
	test: {
		// Tests assert English UI text; pin the inferred UI language so a Korean or
		// Chinese host locale (navigator.language follows the OS) cannot flip it.
		setupFiles: ["./vitest.setup.ts"],
		maxWorkers: process.env.GITHUB_ACTIONS
			? availableParallelism()
			: Number(process.env.OMP_VITEST_WORKERS) || workerBudget(),
		// `--shard` deals files by measured cost, not by count, and a run starts its longest files first
		// (scripts/vitest-sequencer.ts).
		sequence: { sequencer: CostSequencer },
		projects: [
			{
				extends: true,
				test: {
					name: "renderer",
					include: [RENDERER],
					// Merged after the root's setup file (vitest.renderer-setup.ts: linkedom's documents in standards mode).
					setupFiles: ["./vitest.renderer-setup.ts"],
					// Projects on different pools run at the same time, each with
					// maxWorkers, which oversubscribes the cores and times out the
					// heavier tests; separate groups run one after the other.
					sequence: { groupOrder: 0 },
					// Worker threads instead of a child process per test file: each file
					// still gets a fresh module graph (isolate stays on), without a
					// process start per file.
					pool: "threads",
					deps: {
						// Most of a component test's startup is loading these from thousands
						// of small files (lucide-react's per-icon modules, linkedom's ESM
						// tree); pre-bundled once per run they load as a few files. `react`
						// itself stays external, so the bundles and the tests share one
						// React. Markdown and Zod also reach hundreds of isolated workers
						// through shared components and the account schemas.
						optimizer: {
							ssr: {
								enabled: true,
								include: [
									"lucide-react",
									"linkedom",
									"react-dom",
									"react-dom/client",
									"react-dom/server",
									"react-markdown",
									"remark-gfm",
									"remark-math",
									"rehype-sanitize",
									"zod/mini",
									"zod",
									"zod/v4/locales/en.js",
								],
							},
						},
					},
				},
			},
			{
				extends: true,
				test: {
					// Main process, bridge and scripts: real subprocesses, sockets, PATH and
					// env edits, so each file keeps its own process (`forks`).
					name: "tooling",
					setupFiles: ["./scripts/vitest-native.ts"],
					sequence: { groupOrder: 1 },
					// Starting a process costs several times more on Windows, and the git-driven tests
					// (autopilot audit/ship, workspace walk) spawn dozens: 5 s timed them out on windows-latest.
					// Their beforeEach hooks run git too (a repository, a remote, a worktree), so hooks get the same.
					testTimeout: process.platform === "win32" ? 20_000 : 5_000,
					hookTimeout: process.platform === "win32" ? 20_000 : 10_000,
					// `tmp/` is gitignored scratch (captures, a clone of another repository): never this repository's tests.
					exclude: [...configDefaults.exclude, RENDERER, "tmp/**", ".cache/**"],
				},
			},
		],
	},
});
