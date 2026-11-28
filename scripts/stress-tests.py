#!/usr/bin/env python3
"""Run the workspace's tests several times and report the ones that fail.

Used by .github/workflows/stress.yml (docs/testing.md). Two commands:

  stress-tests.py run RUNS OUT_DIR [--budget-minutes M] [-- TEST_ARGS...]
      Run `cargo test --workspace` (no doctests) up to RUNS times and write
      OUT_DIR/failures.json, plus a Markdown summary with each test binary's
      time per run. Build the tests first (`cargo test --workspace --no-run`)
      so every run only runs them. Stops early, before the run that would
      overrun the budget, so the job ends before its timeout and still reports.

  stress-tests.py report OUT_DIR OS
      For every failing test, comment on its open issue, or open one titled
      "Flaky on <OS> CI: <test>" labelled `flaky`. Needs `gh` and GH_TOKEN
      with `issues: write`, GITHUB_REPOSITORY, and GITHUB_SERVER_URL /
      GITHUB_RUN_ID / GITHUB_SHA for the links. With STRESS_DRY_RUN=1 it
      prints the issues and comments instead.

Exit status: `run` exits 1 when a test failed, so the job shows red.
"""

import json
import os
import re
import subprocess
import sys
import time

# `cargo test` without doctests: they compile again on every run and aren't
# where flakes come from.
CARGO = ["cargo", "test", "--workspace", "--lib", "--bins", "--tests", "--no-fail-fast"]

RUNNING = re.compile(r"^\s*Running (?:unittests )?(\S+) \((\S+)\)")
RESULT = re.compile(r"^test result: \w+\. .* finished in ([\d.]+)s")
FAILED = re.compile(r"^test (\S+) \.\.\. FAILED")
OUTPUT = re.compile(r"^---- (\S+) stdout ----$")
# Keep this much of a failing test's output in the report.
EXCERPT_LINES = 40


def binary_name(source, path):
    """`coqo (src/main.rs)` or `lifecycle (tests/lifecycle.rs)`."""
    crate = os.path.basename(path).rsplit("-", 1)[0]
    return f"{crate} ({source})"


def parse(log):
    """The failing tests, their output and each binary's time, from one run."""
    failed, excerpts, times = [], {}, {}
    binary = None
    lines = log.splitlines()
    i = 0
    while i < len(lines):
        line = lines[i]
        if m := RUNNING.match(line):
            binary = binary_name(m.group(1), m.group(2))
        elif m := RESULT.match(line):
            if binary:
                times[binary] = float(m.group(1))
        elif m := FAILED.match(line):
            failed.append((binary, m.group(1)))
        elif m := OUTPUT.match(line):
            body = []
            i += 1
            while i < len(lines) and not (
                OUTPUT.match(lines[i]) or lines[i] in ("failures:", "successes:")
            ):
                body.append(lines[i])
                i += 1
            # Keep the end of the output: the panic is last.
            excerpts[(binary, m.group(1))] = "\n".join(body).strip()
            continue
        i += 1
    return failed, excerpts, times


def run(runs, out, budget_minutes, test_args):
    os.makedirs(out, exist_ok=True)
    failures = {}  # "binary::test" -> {binary, test, runs: [n], excerpt}
    times = {}  # binary -> [seconds per run]
    started = time.monotonic()
    longest = 0.0
    done = 0
    for n in range(1, runs + 1):
        elapsed = time.monotonic() - started
        if done and elapsed + longest * 1.5 > budget_minutes * 60:
            print(f"Stopping after {done} runs: another would overrun the budget.")
            break
        print(f"::group::Run {n} of {runs}", flush=True)
        t0 = time.monotonic()
        proc = subprocess.run(
            CARGO + (["--", *test_args] if test_args else []), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace"
        )
        longest = max(longest, time.monotonic() - t0)
        sys.stdout.write(proc.stdout)
        print("::endgroup::", flush=True)
        with open(os.path.join(out, f"run-{n}.log"), "w") as f:
            f.write(proc.stdout)
        failed, excerpts, run_times = parse(proc.stdout)
        for binary, secs in run_times.items():
            times.setdefault(binary, []).append(secs)
        for binary, test in failed:
            entry = failures.setdefault(
                f"{binary}::{test}",
                {"binary": binary, "test": test, "runs": [], "excerpt": ""},
            )
            entry["runs"].append(n)
            entry["excerpt"] = excerpts.get((binary, test), entry["excerpt"])
        if proc.returncode != 0 and not failed:
            # A build error or a crashed test binary, not a test.
            entry = failures.setdefault(
                "cargo test",
                {"binary": "", "test": "cargo test", "runs": [], "excerpt": ""},
            )
            entry["runs"].append(n)
            entry["excerpt"] = "\n".join(proc.stdout.splitlines()[-EXCERPT_LINES:])
        print(f"Run {n}: {len(failed)} failed, {time.monotonic() - t0:.0f}s", flush=True)
        done = n

    result = {"runs": done, "failures": sorted(failures.values(), key=lambda f: -len(f["runs"]))}
    with open(os.path.join(out, "failures.json"), "w") as f:
        json.dump(result, f, indent=2)

    summary = [f"## Stress: {done} runs", ""]
    if result["failures"]:
        summary += ["| Test | Binary | Failed runs |", "|---|---|---|"]
        for f in result["failures"]:
            summary.append(f"| `{f['test']}` | {f['binary']} | {len(f['runs'])} of {done} |")
    else:
        summary.append("No test failed.")
    summary += ["", "### Time per test binary (seconds, slowest first)", ""]
    summary += ["| Binary | Max | Mean |", "|---|---|---|"]
    for binary, secs in sorted(times.items(), key=lambda kv: -max(kv[1])):
        if max(secs) >= 1:
            summary.append(f"| {binary} | {max(secs):.1f} | {sum(secs) / len(secs):.1f} |")
    text = "\n".join(summary) + "\n"
    print(text)
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a") as f:
            f.write(text)
    return 1 if result["failures"] else 0


def gh(*args, input=None):
    if os.environ.get("STRESS_DRY_RUN") and args[0] in ("issue", "label"):
        print("dry run: gh", " ".join(args[:3]), "...")
        if input:
            print(input)
        return "https://github.com/dry/run/issues/0\n"
    proc = subprocess.run(
        ["gh", *args], input=input, stdout=subprocess.PIPE, text=True, check=True
    )
    return proc.stdout


def open_issues(repo):
    out = gh("api", "--paginate", f"repos/{repo}/issues?state=open&per_page=100",
             "--jq", ".[] | select(.pull_request | not) | {number, title}")
    return [json.loads(line) for line in out.splitlines() if line.strip()]


def existing_issue(issues, test):
    """An open issue about `test`: its title names the test path, or its name."""
    name = test.rsplit("::", 1)[-1]
    for issue in issues:
        if test in issue["title"]:
            return issue["number"]
    for issue in issues:
        if re.search(rf"(?<![\w]){re.escape(name)}(?![\w])", issue["title"]):
            return issue["number"]
    return None


def report(out, os_name):
    with open(os.path.join(out, "failures.json")) as f:
        result = json.load(f)
    if not result["failures"]:
        print("No failures to report.")
        return 0
    repo = os.environ["GITHUB_REPOSITORY"]
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    run_url = f"{server}/{repo}/actions/runs/{os.environ.get('GITHUB_RUN_ID', '')}"
    sha = os.environ.get("GITHUB_SHA", "")
    # Ignore the error when the label exists (or the other OS's job just made it).
    try:
        gh("label", "create", "flaky", "--repo", repo, "--color", "d93f0b",
           "--description", "A test that fails some runs and passes others")
    except subprocess.CalledProcessError:
        pass
    issues = open_issues(repo)
    for f in result["failures"]:
        test = f["test"]
        excerpt = "\n".join(f["excerpt"].splitlines()[-EXCERPT_LINES:]).replace("```", "'''")
        evidence = (
            f"The nightly stress run failed `{test}` ({f['binary'] or 'build'}) on "
            f"**{os_name}** in {len(f['runs'])} of {result['runs']} runs "
            f"(runs {', '.join(map(str, f['runs']))}) at {sha[:12]}.\n\n"
            f"Run: {run_url}\n\n"
            f"Last output:\n\n```\n{excerpt}\n```\n"
        )
        number = existing_issue(issues, test)
        if number:
            gh("issue", "comment", str(number), "--repo", repo, "--body-file", "-", input=evidence)
            print(f"{test}: commented on #{number}")
            continue
        body = (
            evidence
            + "\n## Scope\n\nFind and fix the root cause, and make the test wait on the state it asserts. "
            "No sleeps, retries or longer timeouts (docs/testing.md).\n\n"
            "## Acceptance\n\n"
            "- [ ] The test passes 30 runs in a row locally under load (a niced build alongside).\n"
            "- [ ] Two macOS CI reruns of the fix are green.\n"
        )
        url = gh("issue", "create", "--repo", repo, "--title",
                 f"Flaky on {os_name} CI: {test}", "--label", "flaky",
                 "--body-file", "-", input=body).strip()
        print(f"{test}: opened {url}")
        issues.append({"number": int(url.rsplit("/", 1)[-1]), "title": f"Flaky on {os_name} CI: {test}"})
    return 0


def main(argv):
    if len(argv) >= 3 and argv[0] == "run":
        test_args = []
        if "--" in argv:
            test_args = argv[argv.index("--") + 1 :]
            argv = argv[: argv.index("--")]
        budget = 100
        if "--budget-minutes" in argv:
            budget = float(argv[argv.index("--budget-minutes") + 1])
        return run(int(argv[1]), argv[2], budget, test_args)
    if len(argv) == 3 and argv[0] == "report":
        return report(argv[1], argv[2])
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
