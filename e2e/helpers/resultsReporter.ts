import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import WDIOReporter, {
	type HookStats,
	type RunnerStats,
	type SuiteStats,
	type TestStats,
} from "@wdio/reporter";
import type { Reporters } from "@wdio/types";

// Writes the test results as JSON in the shape of Playwright's JSON report (only the
// fields DefGuard/testing reads), so the results are gathered into milestone issues
// the same way as core's (DefGuard/testing .github/scripts/fetch-e2e-results.sh).
//
// A scenario is linked by a tag at the end of the test title:
//   it("connects ... @scenario:desktop-vpn-connecting-to-conflicting-location", ...)
// The tag is removed from the title and listed in `tags`, as Playwright does.
//
// WebdriverIO runs one worker per spec file, so each worker writes its own part
// (<resultsDir>/parts/<cid>-<start time>.json) and mergeResults() joins them into
// <resultsDir>/results.json once all workers are done (onComplete in the wdio config).
// A spec file retried after a failure (specFileRetries) runs again with the same cid: its parts
// are joined per test, so a test that failed and then passed counts as flaky.

type Status = "expected" | "unexpected" | "flaky" | "skipped";

type Attempt = {
	status: "passed" | "failed" | "skipped";
	startTime: string;
	duration: number;
	retry: number;
	error?: { message: string };
};

type Spec = {
	id: string;
	title: string;
	file: string;
	line: number;
	column: number;
	tags: string[];
	ok: boolean;
	tests: {
		projectName: string;
		status: Status;
		annotations: { type: string; description?: string }[];
		results: Attempt[];
	}[];
};

type Part = {
	file: string;
	specs: Spec[];
	errors: { message: string }[];
	startTime: string;
	endTime: string;
};

export type ResultsReporterOptions = {
	resultsDir: string;
	// test files are named relative to it, like Playwright's testDir
	testDir: string;
	// shown as the test's "browser" in the issue comments, e.g. "android", "linux"
	projectName: string;
};

const TAG = /\s*@(scenario:[a-z0-9-]+)/g;

export const splitTags = (title: string) => ({
	title: title.replace(TAG, "").trim(),
	tags: [...title.matchAll(TAG)].map((match) => match[1]),
});

// The titles of every it() in a spec file, with their line numbers, so a test that
// never ran (its suite's before hook failed) is still reported, and every test gets
// its line for the source link.
const titlesInFile = (file: string) => {
	const source = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
	const found: { title: string; line: number }[] = [];
	const pattern =
		/\b(?:it|xit)(?:\.skip|\.only)?\(\s*(["'`])((?:\\.|(?!\1)[^\\])*)\1/g;
	for (const match of source.matchAll(pattern)) {
		const line = source.slice(0, match.index).split("\n").length;
		found.push({ title: match[2].replace(/\\(.)/g, "$1"), line });
	}
	return found;
};

// The stack usually starts with the message: then the stack alone
const message = (error?: Error) =>
	error
		? error.stack?.includes(error.message)
			? error.stack
			: [error.message, error.stack].filter(Boolean).join("\n")
		: undefined;

const allSuites = (suites: SuiteStats[]): SuiteStats[] =>
	suites.flatMap((suite) => [suite, ...allSuites(suite.suites)]);

export default class ResultsReporter extends WDIOReporter {
	private resultsOptions: ResultsReporterOptions;

	constructor(options: Partial<Reporters.Options & ResultsReporterOptions>) {
		// No log file of its own: it writes JSON files instead, and nothing to stdout
		super({
			...options,
			stdout: true,
			writeStream: options.writeStream ?? { write: () => true },
		});
		const { resultsDir, testDir, projectName } = options;
		if (!resultsDir || !testDir || !projectName) {
			throw new Error(
				"ResultsReporter needs resultsDir, testDir and projectName",
			);
		}
		this.resultsOptions = { resultsDir, testDir, projectName };
	}

	onRunnerEnd(runner: RunnerStats) {
		const { resultsDir, testDir, projectName } = this.resultsOptions;
		// a path, or a file:// URL (WebdriverIO 9 passes spec files as URLs)
		const spec = runner.specs[0] ?? "";
		const specFile = spec.startsWith("file:") ? fileURLToPath(spec) : spec;
		const file = path.relative(testDir, specFile);
		const suites = allSuites(Object.values(this.suites)).filter(
			(suite, index, list) => list.indexOf(suite) === index,
		);
		const failedHooks = suites
			.flatMap((suite) => suite.hooks)
			.filter((hook: HookStats) => hook.state === "failed");
		// No test of the file ran, yet the runner failed: the file broke before its
		// tests (e.g. an error while loading it). Its tests count as failed, not skipped.
		const noneRan =
			failedHooks.length === 0 &&
			suites.every((suite) => suite.tests.length === 0);
		const fileError =
			noneRan && (runner.failures || runner.error)
				? `The spec file failed before any test ran${runner.error ? `: ${runner.error}` : " (e.g. an error while loading it), see the job log"}`
				: "";
		const hookError =
			failedHooks
				.map((hook) => `${hook.title}: ${message(hook.error) ?? "failed"}`)
				.join("\n") || fileError;

		// Every attempt of a test, by its title (a retried test starts a new entry)
		const attempts = new Map<string, TestStats[]>();
		for (const test of suites.flatMap((suite) => suite.tests)) {
			const earlier = attempts.get(test.title) ?? [];
			// WebdriverIO reports a skipped test twice (pending, then skipped)
			const skipped = (state?: string) =>
				state === "pending" || state === "skipped";
			if (skipped(test.state) && skipped(earlier.at(-1)?.state)) continue;
			attempts.set(test.title, [...earlier, test]);
		}

		const specs: Spec[] = [];
		const lines = titlesInFile(specFile);
		const titles = [
			...new Set([...lines.map((item) => item.title), ...attempts.keys()]),
		];
		for (const rawTitle of titles) {
			const { title, tags } = splitTags(rawTitle);
			const runs = attempts.get(rawTitle) ?? [];
			const last = runs.at(-1);
			const results: Attempt[] = runs.map((test, retry) => ({
				status:
					test.state === "passed"
						? "passed"
						: test.state === "failed"
							? "failed"
							: "skipped",
				startTime: new Date(test.start).toISOString(),
				duration: test.duration ?? 0,
				retry,
				...(test.error
					? { error: { message: message(test.error) ?? "" } }
					: {}),
			}));
			let status: Status;
			const annotations: Spec["tests"][number]["annotations"] = [];
			if (!last) {
				// In the file but never run: its suite's before hook failed, or it was
				// left out (it.skip, a grep)
				if (hookError) {
					status = "unexpected";
					results.push({
						status: "failed",
						startTime: new Date(runner.start).toISOString(),
						duration: 0,
						retry: 0,
						error: {
							message: fileError
								? `Not run: ${fileError}`
								: `Not run, a hook failed:\n${hookError}`,
						},
					});
				} else {
					status = "skipped";
					annotations.push({ type: "skip", description: "not run" });
				}
			} else if (last.state === "passed") {
				status = runs.length > 1 ? "flaky" : "expected";
			} else if (last.state === "failed") {
				status = "unexpected";
			} else {
				status = "skipped";
				annotations.push({
					type: "skip",
					description: (last as TestStats & { pendingReason?: string })
						.pendingReason,
				});
			}
			specs.push({
				id: crypto.createHash("sha1").update(`${file}\n${title}`).digest("hex"),
				title,
				file,
				line: lines.find((item) => item.title === rawTitle)?.line ?? 0,
				column: 0,
				tags,
				ok: status !== "unexpected",
				tests: [{ projectName, status, annotations, results }],
			});
		}

		const part: Part = {
			file,
			specs,
			errors: fileError
				? [{ message: `Error: ${file}: ${fileError}` }]
				: runner.error
					? [{ message: String(runner.error) }]
					: [],
			startTime: new Date(runner.start).toISOString(),
			endTime: new Date(runner.end ?? Date.now()).toISOString(),
		};
		const partsDir = path.join(resultsDir, "parts");
		fs.mkdirSync(partsDir, { recursive: true });
		fs.writeFileSync(
			path.join(
				partsDir,
				`${runner.cid}-${new Date(runner.start).getTime()}.json`,
			),
			JSON.stringify(part, null, 2),
		);
	}
}

// Joins the workers' parts into <resultsDir>/results.json.
export const mergeResults = (
	resultsDir: string,
	configFile: string,
	exitCode?: number,
) => {
	const partsDir = path.join(resultsDir, "parts");
	const parts: Part[] = fs.existsSync(partsDir)
		? fs
				.readdirSync(partsDir)
				.filter((name) => name.endsWith(".json"))
				.sort()
				.map((name) =>
					JSON.parse(fs.readFileSync(path.join(partsDir, name), "utf8")),
				)
		: [];
	// One entry per spec file: the attempts of a retried file are joined per test
	const byFile = new Map<string, Part[]>();
	for (const part of parts) {
		byFile.set(part.file, [...(byFile.get(part.file) ?? []), part]);
	}
	const files = [...byFile.values()].map((attempts) => {
		// the attempts of a retried file, in the order they ran
		attempts.sort((a, b) => Date.parse(a.startTime) - Date.parse(b.startTime));
		const last = attempts.at(-1) as Part;
		const specs = last.specs.map((spec) => {
			const earlier = attempts
				.slice(0, -1)
				.flatMap((part) => part.specs.filter((s) => s.title === spec.title))
				.flatMap((s) => s.tests[0].results);
			if (!earlier.length) return spec;
			const test = spec.tests[0];
			const results = [...earlier, ...test.results].map((result, retry) => ({
				...result,
				retry,
			}));
			const failedBefore = earlier.some((result) => result.status === "failed");
			const status: Status =
				test.status === "expected" && failedBefore ? "flaky" : test.status;
			return {
				...spec,
				ok: status !== "unexpected",
				tests: [{ ...test, status, results }],
			};
		});
		return {
			...last,
			specs,
			startTime: attempts[0].startTime,
			// errors of an earlier attempt are gone if the file passed on retry
			errors: last.errors,
		};
	});
	const specs = files.flatMap((part) => part.specs);
	const count = (status: Status) =>
		specs.filter((spec) => spec.tests[0].status === status).length;
	const starts = parts.map((part) => Date.parse(part.startTime));
	const ends = parts.map((part) => Date.parse(part.endTime));
	const startTime = starts.length ? Math.min(...starts) : Date.now();
	const errors = files.flatMap((part) => part.errors);
	if (!parts.length && exitCode) {
		errors.push({ message: `Error: no test ran (wdio exit code ${exitCode})` });
	}
	const results = {
		config: { configFile, shard: null },
		suites: files.map((part) => ({
			title: part.file,
			file: part.file,
			line: 0,
			column: 0,
			specs: part.specs,
			suites: [],
		})),
		errors,
		stats: {
			startTime: new Date(startTime).toISOString(),
			duration: ends.length ? Math.max(...ends) - startTime : 0,
			expected: count("expected"),
			unexpected: count("unexpected"),
			flaky: count("flaky"),
			skipped: count("skipped"),
		},
	};
	fs.writeFileSync(
		path.join(resultsDir, "results.json"),
		JSON.stringify(results, null, 2),
	);
};

// Removes the results of an earlier run (onPrepare)
export const clearResults = (resultsDir: string) => {
	fs.rmSync(path.join(resultsDir, "parts"), { recursive: true, force: true });
	fs.rmSync(path.join(resultsDir, "results.json"), { force: true });
};
