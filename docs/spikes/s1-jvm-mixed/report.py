"""Turn the results/*.json of run.py into the Markdown tables in results.md."""

import json
import sys
from pathlib import Path

OPTIONS = [
    ("A", "A · kotlin-lsp alone"),
    ("B", "B · JDT LS + kotlin-lsp, routed"),
    ("Bstitch", "B+s · B + stitching only"),
    ("Bstar", "B* · B + classpath glue + stitching"),
]


def load(d: Path, o: str, kind: str):
    p = d / f"{o}-{kind}.json"
    return json.loads(p.read_text()) if p.exists() else None


def fmt_s(v):
    return "never" if v is None else f"{v:.1f} s"


def main():
    d = Path(sys.argv[1])
    cold = {o: load(d, o, "cold") for o, _ in OPTIONS}
    restart = {o: load(d, o, "restart") for o, _ in OPTIONS}
    print("## Summary\n")
    print("| | " + " | ".join(n for _, n in OPTIONS) + " |")
    print("|---|" + "---|" * len(OPTIONS))

    def row(label, f):
        cells = []
        for o, _ in OPTIONS:
            try:
                cells.append(f(o))
            except Exception:  # noqa: BLE001
                cells.append("–")
        print(f"| {label} | " + " | ".join(cells) + " |")

    row("Cases passed (cold run)", lambda o: f"**{cold[o]['score']}**")
    row("Cases passed (restart)", lambda o: restart[o]["score"] if restart[o] else "not run")
    row("Cold: first Kotlin result", lambda o: fmt_s(cold[o]["ready"]["first_kotlin_result_s"]))
    row("Cold: first Java result", lambda o: fmt_s(cold[o]["ready"]["first_java_result_s"]))
    row("Cold: import and indexing settled", lambda o: fmt_s(cold[o]["ready"]["settled_s"]))
    row("Restart: first Kotlin result", lambda o: fmt_s(restart[o]["ready"]["first_kotlin_result_s"]))
    row("Restart: first Java result", lambda o: fmt_s(restart[o]["ready"]["first_java_result_s"]))
    row("Warm, all requests p50 / p95", lambda o: f"{cold[o]['warm_ms']['all']['p50']} / {cold[o]['warm_ms']['all']['p95']} ms")
    row("Warm, definition p50 / p95", lambda o: f"{cold[o]['warm_ms']['definition']['p50']} / {cold[o]['warm_ms']['definition']['p95']} ms")
    row("Warm, references p50 / p95", lambda o: f"{cold[o]['warm_ms']['references']['p50']} / {cold[o]['warm_ms']['references']['p95']} ms")
    row("RSS after the cases (kotlin-lsp + JDT LS)",
        lambda o: f"{cold[o]['rss_mb']['kotlin-lsp'] + cold[o]['rss_mb']['jdtls']} MB ({cold[o]['rss_mb']['kotlin-lsp']} + {cold[o]['rss_mb']['jdtls']})")
    row("Peak RSS (kotlin-lsp + JDT LS)",
        lambda o: f"{cold[o]['peak_rss_mb']['kotlin-lsp'] + cold[o]['peak_rss_mb']['jdtls']} MB ({cold[o]['peak_rss_mb']['kotlin-lsp']} + {cold[o]['peak_rss_mb']['jdtls']})")
    row("`.class` files in target/classes after start (mvn wrote 24)", lambda o: str(len(cold[o]["classes_after_start"])))

    def edit(o, key, field):
        e = cold[o]["edit"].get(key)
        if e is None:
            return "n/a"
        return fmt_s(e[field])

    row("Edit, no compile: Java → new Kotlin fn navigates", lambda o: edit(o, "no_compile", "definition_ok_after_s"))
    row("Edit, no compile: Java diagnostics clean", lambda o: "not analyzed" if o == "A" else edit(o, "no_compile", "java_clean_after_s"))
    row("Edit, `mvnw compile -pl checkout-app -am`", lambda o: (
        "n/a" if "after_kotlin_compile" not in cold[o]["edit"] else
        f"{cold[o]['edit']['after_kotlin_compile']['compile_s']} s, rc {cold[o]['edit']['after_kotlin_compile']['compile_rc']}"))
    row("Edit, after compile: Java diagnostics clean", lambda o: edit(o, "after_kotlin_compile", "java_clean_after_s"))

    print("\n## Per case (cold run)\n")
    print("| Case | " + " | ".join(o.replace("Bstar", "B*").replace("Bstitch", "B+s") for o, _ in OPTIONS) + " |")
    print("|---|" + "---|" * len(OPTIONS))
    ids = [c["id"] for c in cold["A"]["cases"]]
    for i, cid in enumerate(ids):
        cells = []
        for o, _ in OPTIONS:
            c = cold[o]["cases"][i]
            cells.append("✅" if c["ok"] else "❌")
        print(f"| {cid} | " + " | ".join(cells) + " |")
    print("\n## Failure details (cold run)\n")
    for o, name in OPTIONS:
        fails = [c for c in cold[o]["cases"] if not c["ok"]]
        print(f"**{name}:** {len(fails)} failed.\n")
        for c in fails:
            print(f"- {c['id']}: {c['detail'][:160]}")
        print()
    print("## Edit scenario, raw\n")
    for o, name in OPTIONS:
        print(f"- {name}: `{json.dumps(cold[o]['edit'])}`")


if __name__ == "__main__":
    main()
