/** Run with Bun from the checkout root. Follow actual TypeScript symbols so page.evaluate and
 * app.evaluate stay distinct even in destructuring, chained calls and aliased fixtures. */
import { relative } from "node:path";
import ts from "@typescript/typescript6";

const config = ts.readConfigFile("tsconfig.json", ts.sys.readFile);
const { options } = ts.parseJsonConfigFileContent(config.config, ts.sys, process.cwd());
const files = ts.sys.readDirectory("e2e", [".ts", ".tsx"]);
if (!files.length) throw new Error("Run from the checkout root");
// Only the page's Window declarations are ambient. No src/main global should make a spec compile.
const program = ts.createProgram(
	[
		...files,
		"src/renderer/global.d.ts",
		"src/renderer/dev-harness/boot.ts",
		"playwright.config.ts",
		"scripts/vitest-orphan-guard.ts",
	],
	options,
);
const checker = program.getTypeChecker();
const counts = new Map<string, number>();
const pathOf = (path: string) => relative(process.cwd(), path).replaceAll("\\", "/");

function category(file: string, body: string): string {
	if (/webContents|armMain|readMain|__momoPreview/.test(body) && file.includes("preview")) return "Preview inspection";
	if (/Notification|notices|__shown|__notifications/.test(body)) return "notifications";
	if (
		/getAppMetrics|getGPU|momoLag|monitorEventLoop|ProfilerSession|inspector\/promises|momoTranscriptBenchmark|momoIpc/.test(
			body,
		)
	)
		return "performance";
	if (/dialog|restartWithSetup/.test(body)) return "dialogs and quit";
	if (/BrowserWindow|nativeTheme|powerSaveBlocker/.test(body)) return "native window and theme";
	if (/isPackaged|getPreferredSystemLanguages/.test(body)) return "launch facts";
	if (/clipboard|__momoMenus|\{ shell \}/.test(body)) return "OS integration";
	if (/FixtureGuard|uncaught|mainUncaught/.test(body)) return "Node instrumentation";
	if (/ipcMain|audit|releaseAuditPrefs/.test(body)) return "IPC overrides";
	throw new Error(`Unclassified hosted call: ${body.slice(0, 140)}`);
}
for (const source of program.getSourceFiles()) {
	const file = pathOf(source.fileName);
	if (file.startsWith("src/main/")) throw new Error(`Playwright still imports ${file}`);
	if (!file.startsWith("e2e/")) continue;
	function visit(node: ts.Node) {
		if (
			ts.isCallExpression(node) &&
			ts.isPropertyAccessExpression(node.expression) &&
			node.expression.name.text === "evaluate"
		) {
			const target = node.expression.expression;
			const type = checker.typeToString(checker.getTypeAtLocation(target));
			if (/\b(ElectronApplication|ShellApplication)\b/.test(type)) {
				const body = node.arguments[0].getText(source);
				const group = category(file, body);
				counts.set(group, (counts.get(group) ?? 0) + 1);
				const line = source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;
				console.log([`${file}:${line}`, group, target.getText(source)].join("\t"));
			}
		}
		ts.forEachChild(node, visit);
	}
	const errors = [...program.getSyntacticDiagnostics(source), ...program.getSemanticDiagnostics(source)];
	if (errors.length)
		throw new Error(
			ts.formatDiagnostics(errors, {
				getCanonicalFileName: x => x,
				getCurrentDirectory: process.cwd,
				getNewLine: () => "\n",
			}),
		);
	visit(source);
}
for (const [name, count] of [...counts].sort()) console.log(name, count);
console.log(
	"Hosted evaluations:",
	[...counts.values()].reduce((a, b) => a + b, 0),
);
if (process.argv.includes("--require-native") && counts.size) throw new Error("Hosted evaluations remain");
