"""Spike S1 (#8): measure Java<->Kotlin navigation on fixtures/checkout-service.

    python3 -I run.py <option> <fixture-dir> <out-dir> [--reuse-ws]

Options:
  A      JetBrains kotlin-lsp alone; .java and .kt files both go to it.
  B      JDT LS for .java, kotlin-lsp for .kt, routed per file (PLAN §7.2 as written).
  Bstar  B plus Coqo glue: Kotlin classes on JDT LS's classpath, no output-folder
         scrub, and stitching (class file -> source through kotlin-lsp symbols,
         and cross-server merging of references, implementations and hierarchies).
  Bstitch  B plus the stitching only: JDT LS as shipped, no classpath glue.

It copies the fixture to <out-dir>/ws (unless --reuse-ws), runs `mvnw compile`,
starts the servers, measures cold start, runs every case (correctness), repeats
them for warm latency, records memory, runs the edit scenario, and writes
results.json.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import unquote

sys.path.insert(0, str(Path(__file__).parent))
from cases import CASES, F, T  # noqa: E402
from lsp import Client, LspError, path_to_uri, uri_to_path  # noqa: E402

TOOLS = Path(os.environ.get("S1_TOOLS", str(Path.home() / "coqo-spike-tools")))
JDK = TOOLS / "jdk21"  # the project JDK (Maven, kotlin-lsp's import, JDT LS's runtime for the project)
JAVA25 = Path(os.environ.get("S1_JAVA25", "/usr/lib/jvm/java-25-openjdk"))  # JDT LS 1.63 itself needs 25
KLS = TOOLS / "kotlin-lsp/kotlin-server-271.3588.0"
JDTLS = TOOLS / "jdtls"
HERE = Path(__file__).parent
WARM_REPEATS = int(os.environ.get("S1_REPEATS", "10"))
ENV = dict(os.environ, JAVA_HOME=str(JDK), PATH=f"{JDK}/bin:" + os.environ["PATH"])


# --- workspace -------------------------------------------------------------------


def prepare_ws(fixture: Path, ws: Path) -> float:
    if ws.exists():
        shutil.rmtree(ws)
    shutil.copytree(fixture, ws, ignore=shutil.ignore_patterns("target", ".classpath", ".project", ".settings"))
    t = time.monotonic()
    subprocess.run(["nice", "-n", "19", "./mvnw", "-q", "-o", "-B", "test-compile"], cwd=ws, env=ENV, check=True)
    return time.monotonic() - t


def kotlin_classes(ws: Path) -> None:
    """Coqo glue for JDT LS: Kotlin compiler output in a folder JDT LS reads as a library."""
    for module in ("checkout-core", "checkout-app"):
        src = ws / module / "target/classes"
        dst = ws / module / "target/coqo-kotlin-classes"
        if dst.exists():
            shutil.rmtree(dst)
        dst.mkdir(parents=True)
        for cls in src.rglob("*.class"):
            # Only the Kotlin compiler's output: classes carrying kotlin.Metadata.
            if b"Lkotlin/Metadata;" in cls.read_bytes():
                target = dst / cls.relative_to(src)
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(cls, target)


def add_kotlin_lib_to_classpath(ws: Path) -> bool:
    changed = False
    for module in ("checkout-core", "checkout-app"):
        cp = ws / module / ".classpath"
        if not cp.exists():
            continue
        s = cp.read_text()
        if "coqo-kotlin-classes" not in s:
            s = s.replace(
                '\t<classpathentry kind="output"',
                '\t<classpathentry exported="true" kind="lib" path="target/coqo-kotlin-classes"/>\n\t<classpathentry kind="output"',
            )
            cp.write_text(s)
            changed = True
    return changed


# --- servers ---------------------------------------------------------------------


def start_kotlin(ws: Path, run: Path) -> Client:
    cmd = [str(KLS / "bin/intellij-server"), "--stdio", f"--system-path={run / 'kotlin-system'}"]
    c = Client("kotlin-lsp", cmd, str(ws), ENV, str(run / "kotlin-lsp.log"))
    c.start()
    c.initialize(str(ws), {})
    return c


def start_jdtls(ws: Path, run: Path, glue: bool) -> Client:
    launcher = next((JDTLS / "plugins").glob("org.eclipse.equinox.launcher_*.jar"))
    cmd = [
        str(JAVA25 / "bin/java"),
        "-Djdk.xml.maxGeneralEntitySizeLimit=0",
        "-Djdk.xml.totalEntitySizeLimit=0",
        "-Declipse.application=org.eclipse.jdt.ls.core.id1",
        "-Dosgi.bundles.defaultStartLevel=4",
        "-Declipse.product=org.eclipse.jdt.ls.core.product",
        "-Dosgi.checkConfiguration=true",
        f"-Dosgi.sharedConfiguration.area={JDTLS / 'config_linux'}",
        "-Dosgi.sharedConfiguration.area.readOnly=true",
        "-Dosgi.configuration.cascaded=true",
        "-Xmx2G",
        "--add-modules=ALL-SYSTEM",
        "--add-opens", "java.base/java.util=ALL-UNNAMED",
        "--add-opens", "java.base/java.lang=ALL-UNNAMED",
        "-jar", str(launcher),
        "-configuration", str(run / "jdtls-config"),
        "-data", str(run / "jdtls-data"),
    ]
    java = {
        "configuration": {"runtimes": [{"name": "JavaSE-21", "path": str(JDK), "default": True}]},
        "import": {"maven": {"enabled": True}},
        "autobuild": {"enabled": True},
    }
    if glue:
        java["settings"] = {"url": str(HERE / "jdt-noscrub.prefs")}
        java["configuration"]["maven"] = {"lifecycleMappings": str(HERE / "m2e-lifecycle-mapping.xml")}
    c = Client("jdtls", cmd, str(ws), ENV, str(run / "jdtls.log"))
    c.settings = {"java": java}
    c.start()
    c.initialize(str(ws), {"settings": {"java": java}, "extendedClientCapabilities": {"classFileContentsSupport": True}})
    return c


# --- positions and matching ------------------------------------------------------


class Ws:
    def __init__(self, root: Path):
        self.root = root
        self.by_name: dict[str, Path] = {}
        for p in root.rglob("*"):
            if p.suffix in (".java", ".kt") and "target" not in p.parts:
                self.by_name.setdefault(p.name, p)
        for name, rel in F.items():
            self.by_name[name] = root / rel

    def path(self, name: str) -> Path:
        return self.by_name[name]

    def line_of(self, name: str, sub: str) -> int:
        for i, line in enumerate(self.path(name).read_text().splitlines()):
            if sub in line:
                return i
        raise ValueError(f"{sub!r} not in {name}")

    def pos(self, name: str, at: str, token: str) -> dict:
        lines = self.path(name).read_text().splitlines()
        for i, line in enumerate(lines):
            if at in line:
                start = line.index(at)
                return {"line": i, "character": line.index(token, start) if token in line[start:] else line.index(token)}
        raise ValueError(f"{at!r} not in {name}")


def loc_parts(loc: dict) -> tuple[str, dict]:
    if "targetUri" in loc:
        return loc["targetUri"], loc.get("targetSelectionRange") or loc["targetRange"]
    return loc["uri"], loc["range"]


def matches(ws: Ws, uri: str, rng: dict, target: tuple[str, str | None]) -> bool:
    name, sub = target
    if not uri.startswith("file:") or not uri_to_path(uri).endswith("/" + name):
        return False
    if sub is None:
        return True
    line = ws.line_of(name, sub)
    return rng["start"]["line"] <= line <= rng["end"]["line"]


def as_list(result) -> list:
    if result is None:
        return []
    return result if isinstance(result, list) else [result]


# --- the router: which server answers what, and the stitching --------------------


IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


class Router:
    def __init__(self, option: str, ws: Ws, kotlin: Client, jdt: Client | None):
        self.option = option
        self.ws = ws
        self.kotlin = kotlin
        self.jdt = jdt
        self.stitch = option in ("Bstar", "Bstitch")
        self.notes: list[str] = []

    def owner(self, name: str) -> Client:
        if self.option == "A" or name.endswith(".kt"):
            return self.kotlin
        return self.jdt

    def open_all(self) -> None:
        for name, p in self.ws.by_name.items():
            if p.suffix == ".kt":
                self.kotlin.did_open(str(p), "kotlin")
            else:
                self.owner(name).did_open(str(p), "java")

    # The token under a position, for stitching.
    def token_at(self, name: str, pos: dict) -> str:
        line = self.ws.path(name).read_text().splitlines()[pos["line"]]
        for m in IDENT.finditer(line):
            if m.start() <= pos["character"] < m.end():
                return m.group(0)
        return ""

    # -- stitch 1: a JDT LS result inside a class file -> the Kotlin source
    def class_to_source(self, loc: dict, token: str) -> list[dict]:
        uri, _ = loc_parts(loc)
        if not uri.startswith("jdt://"):
            return [loc]
        raw = unquote(uri)
        m = re.search(r"<([\w.]+)\(([\w$]+)\.class", raw)
        if not m:
            return []
        package, cls = m.group(1), m.group(2)
        outer = cls.split("$")[0]
        member = kotlin_member_name(token, outer)
        queries = [f"{outer}.{member}", member] if member != outer else [outer]
        for q in queries:
            for sym in as_list(self.kotlin.request("workspace/symbol", {"query": q}, timeout=30)):
                s_uri = sym["location"]["uri"] if "location" in sym else ""
                if not s_uri.endswith(".kt") or package.replace(".", "/") not in s_uri:
                    continue
                if sym["name"].split("(")[0].split(".")[-1] not in (member, outer):
                    continue
                if "range" not in sym["location"]:
                    sym = self.kotlin.request("workspaceSymbol/resolve", sym, timeout=30)
                return [sym["location"]]
        return []

    # -- stitch 2: candidates by name in the other language, verified by definition
    def verified_sites(self, decl_name: str, decl_line: int, ident: str, exts: tuple[str, ...]) -> list[dict]:
        """Usage sites of a declaration in files of `exts`, found as text and kept only
        when that file's own server resolves them to the declaration."""
        names = {ident} | set(kotlin_property_forms(ident))
        out = []
        for name, p in self.ws.by_name.items():
            if p.suffix not in exts:
                continue
            for i, line in enumerate(p.read_text().splitlines()):
                for m in IDENT.finditer(line):
                    if m.group(0) not in names or (name == decl_name and i == decl_line):
                        continue
                    pos = {"line": i, "character": m.start()}
                    for loc in self.definition(name, pos, stitch_reverse=False):
                        uri, rng = loc_parts(loc)
                        if matches(self.ws, uri, rng, (decl_name, None)) and rng["start"]["line"] <= decl_line <= rng["end"]["line"]:
                            out.append({"uri": path_to_uri(p), "range": {"start": pos, "end": {"line": i, "character": m.end()}}})
        return out

    # -- requests ------------------------------------------------------------------

    def definition(self, name: str, pos: dict, stitch_reverse: bool = True) -> list[dict]:
        server = self.owner(name)
        uri = path_to_uri(self.ws.path(name))
        result = as_list(server.request("textDocument/definition", {"textDocument": {"uri": uri}, "position": pos}))
        if not self.stitch:
            return result
        token = self.token_at(name, pos)
        out = []
        for loc in result:
            out.extend(self.class_to_source(loc, token))
        if not out and stitch_reverse and name.endswith(".java"):
            # Reverse: Kotlin declarations with this name whose kotlin-lsp references include this site.
            member = kotlin_member_name(token, "")
            for sym in as_list(self.kotlin.request("workspace/symbol", {"query": member}, timeout=30))[:8]:
                s_uri = sym.get("location", {}).get("uri", "")
                if not s_uri.endswith(".kt") or "range" not in sym["location"]:
                    continue
                rng = sym["location"]["range"]
                refs = as_list(self.kotlin.request("textDocument/references", {
                    "textDocument": {"uri": s_uri}, "position": rng["start"], "context": {"includeDeclaration": False}}))
                if any(r["uri"] == uri and r["range"]["start"]["line"] == pos["line"] for r in refs):
                    out.append(sym["location"])
        return out

    def references(self, name: str, pos: dict) -> list[dict]:
        server = self.owner(name)
        uri = path_to_uri(self.ws.path(name))
        params = {"textDocument": {"uri": uri}, "position": pos, "context": {"includeDeclaration": False}}
        result = as_list(server.request("textDocument/references", params))
        if not self.stitch:
            return result
        # Add the other language's sites, verified by that language's server.
        ident = self.token_at(name, pos)
        other = (".kt",) if name.endswith(".java") else (".java",)
        seen = {(r["uri"], r["range"]["start"]["line"]) for r in result}
        for site in self.verified_sites(name, pos["line"], ident, other):
            if (site["uri"], site["range"]["start"]["line"]) not in seen:
                result.append(site)
        return result

    def implementation(self, name: str, pos: dict) -> list[dict]:
        server = self.owner(name)
        uri = path_to_uri(self.ws.path(name))
        result = as_list(server.request("textDocument/implementation", {"textDocument": {"uri": uri}, "position": pos}))
        if not self.stitch or not name.endswith(".java"):
            return result
        # Kotlin implementations of a Java type or method: Kotlin classes whose supertype
        # resolves (through kotlin-lsp) to the Java type that declares it.
        decl_type = enclosing_type(self.ws.path(name), pos["line"])
        method = self.token_at(name, pos) if self.token_at(name, pos) != decl_type else None
        for kname, p in self.ws.by_name.items():
            if p.suffix != ".kt":
                continue
            lines = p.read_text().splitlines()
            for i, line in enumerate(lines):
                if not re.search(rf"[:,]\s*{decl_type}\b", line):
                    continue
                col = re.search(rf"\b{decl_type}\b", line.split(":", 1)[1]).start() + len(line.split(":", 1)[0]) + 1
                defs = self.definition(kname, {"line": i, "character": col}, stitch_reverse=False)
                if not any(matches(self.ws, *loc_parts(d), (name, None)) for d in defs):
                    continue
                if method is None:
                    cls_line = next(j for j in range(i, -1, -1) if re.search(r"\b(class|object)\b", lines[j]))
                    result.append({"uri": path_to_uri(p), "range": line_range(cls_line)})
                else:
                    for j, l2 in enumerate(lines):
                        if re.search(rf"override\s+fun\s+{method}\b", l2):
                            result.append({"uri": path_to_uri(p), "range": line_range(j)})
        return result

    def type_hierarchy(self, name: str, pos: dict, direction: str) -> list[str]:
        server = self.owner(name)
        uri = path_to_uri(self.ws.path(name))
        items = as_list(server.request("textDocument/prepareTypeHierarchy", {"textDocument": {"uri": uri}, "position": pos}))
        names: list[str] = []
        frontier = items
        for _ in range(2):
            nxt = []
            for item in frontier:
                srv = server
                if self.stitch and item["uri"].endswith(".kt") != (server is self.kotlin):
                    # The item lives in the other language: re-prepare it on its own server.
                    srv, item = self.reprepare(item)
                    if item is None:
                        continue
                try:
                    children = as_list(srv.request(f"typeHierarchy/{direction}", {"item": item}))
                except LspError:
                    children = []
                for ch in children:
                    names.append(ch["name"])
                    nxt.append(ch)
            frontier = nxt
        if self.stitch and name.endswith(".java") and direction == "subtypes":
            for loc in self.implementation(name, pos):
                uri2, rng = loc_parts(loc)
                if uri2.endswith(".kt"):
                    line = Path(uri_to_path(uri2)).read_text().splitlines()[rng["start"]["line"]]
                    m = re.search(r"(?:class|object)\s+(\w+)", line)
                    if m:
                        names.append(m.group(1))
        return names

    def reprepare(self, item: dict):
        path = uri_to_path(item["uri"])
        srv = self.kotlin if path.endswith(".kt") else self.jdt
        if srv is None:
            return None, None
        pos = (item.get("selectionRange") or item["range"])["start"]
        got = as_list(srv.request("textDocument/prepareTypeHierarchy", {"textDocument": {"uri": item["uri"]}, "position": pos}))
        return srv, (got[0] if got else None)

    def call_hierarchy(self, name: str, pos: dict, direction: str) -> list[str]:
        server = self.owner(name)
        uri = path_to_uri(self.ws.path(name))
        items = as_list(server.request("textDocument/prepareCallHierarchy", {"textDocument": {"uri": uri}, "position": pos}))
        names: list[str] = []
        for item in items:
            calls = as_list(server.request(f"callHierarchy/{direction}Calls", {"item": item}))
            key = "from" if direction == "incoming" else "to"
            names += [c[key]["name"] for c in calls]
        if self.stitch and direction == "incoming":
            # Callers in the other language: verified reference sites, named by their enclosing method.
            ident = self.token_at(name, pos)
            other = (".kt",) if name.endswith(".java") else (".java",)
            for site in self.verified_sites(name, pos["line"], ident, other):
                p = Path(uri_to_path(site["uri"]))
                names.append(enclosing_function(p, site["range"]["start"]["line"]))
        return names

    def symbols(self, query: str) -> list[str]:
        out = []
        servers = [self.kotlin] if self.option == "A" else [self.kotlin, self.jdt]
        for s in servers:
            for sym in as_list(s.request("workspace/symbol", {"query": query}, timeout=30)):
                out.append(sym.get("location", {}).get("uri", ""))
            if not self.stitch and self.option != "A":
                break  # raw B: the editor would ask one server; take kotlin-lsp's answer for .kt-first
        return out

    def completion(self, name: str, pos: dict) -> list[str]:
        server = self.owner(name)
        uri = path_to_uri(self.ws.path(name))
        result = server.request("textDocument/completion", {"textDocument": {"uri": uri}, "position": pos}, timeout=60)
        items = result.get("items", []) if isinstance(result, dict) else as_list(result)
        return [i.get("filterText") or i["label"] for i in items]

    def diagnostics(self, name: str) -> list[dict]:
        server = self.owner(name)
        uri = path_to_uri(self.ws.path(name))
        if "diagnosticProvider" in server.server_capabilities:
            try:
                rep = server.request("textDocument/diagnostic", {"textDocument": {"uri": uri}}, timeout=60)
                return rep.get("items", [])
            except (LspError, TimeoutError):
                pass
        return server.diagnostics.get(uri, [])


def kotlin_member_name(token: str, outer: str) -> str:
    """The Kotlin name behind a Java-side name: getQuantity -> quantity, isApproved stays."""
    if token == outer:
        return outer
    m = re.fullmatch(r"get([A-Z]\w*)", token)
    if m:
        return m.group(1)[0].lower() + m.group(1)[1:]
    return token


def kotlin_property_forms(ident: str) -> list[str]:
    """Java accessor names a Kotlin property or Java getter can appear as, both ways."""
    forms = []
    m = re.fullmatch(r"(get|set)([A-Z]\w*)", ident)
    if m:
        forms.append(m.group(2)[0].lower() + m.group(2)[1:])
    elif ident and ident[0].islower() and not ident.startswith("is"):
        forms += ["get" + ident[0].upper() + ident[1:], "set" + ident[0].upper() + ident[1:]]
    return forms


def enclosing_type(path: Path, line: int) -> str:
    lines = path.read_text().splitlines()
    for i in range(line, -1, -1):
        m = re.search(r"\b(?:class|interface|object)\s+(\w+)", lines[i])
        if m:
            return m.group(1)
    return ""


def enclosing_function(path: Path, line: int) -> str:
    lines = path.read_text().splitlines()
    for i in range(line, -1, -1):
        if path.suffix == ".kt":
            m = re.search(r"\bfun\s+(?:[\w.<>]+\.)?(\w+)\s*\(", lines[i])
        else:
            m = re.search(r"^\s*(?:public|protected|private|static|final|\s)*[\w<>\[\],.?]+\s+(\w+)\s*\([^;]*\{\s*$", lines[i])
            if m and re.match(r"\s*(return|new|throw|else)\b", lines[i]):
                m = None
        if m and m.group(1) not in ("if", "for", "while", "switch"):
            return m.group(1)
    return ""


def line_range(i: int) -> dict:
    return {"start": {"line": i, "character": 0}, "end": {"line": i, "character": 0}}


# --- running cases ---------------------------------------------------------------


def run_case(r: Router, ws: Ws, case) -> tuple[bool, str]:
    kind, cid, name, at, token, expected = case
    pos = ws.pos(name, at, token) if name and token else None
    if kind == "definition":
        locs = r.definition(name, pos)
        ok = any(matches(ws, *loc_parts(l), T[e]) for l in locs for e in expected)
        return ok, summarize(locs)
    if kind in ("references", "implementation"):
        locs = r.references(name, pos) if kind == "references" else r.implementation(name, pos)
        found = [e for e in expected if any(matches(ws, *loc_parts(l), e) for l in locs)]
        return len(found) == len(expected), f"{len(found)}/{len(expected)} expected; {summarize(locs)}"
    if kind in ("subtypes", "supertypes"):
        names = r.type_hierarchy(name, pos, kind)
        found = [e for e in expected if e in names]
        return len(found) == len(expected), f"{len(found)}/{len(expected)}: {sorted(set(names))}"
    if kind in ("incoming", "outgoing"):
        names = r.call_hierarchy(name, pos, kind)
        found = [e for e in expected if any(n.split("(")[0] == e for n in names)]
        return len(found) == len(expected), f"{len(found)}/{len(expected)}: {sorted(set(names))}"
    if kind == "symbol":
        uris = r.symbols(at)
        ok = all(any(u.endswith("/" + e) for u in uris) for e in expected)
        return ok, f"{len(uris)} symbols: {[u.rsplit('/', 1)[-1] for u in uris][:6]}"
    if kind == "completion":
        labels = r.completion(name, pos)
        found = [e for e in expected if any(lbl.split("(")[0] == e for lbl in labels)]
        return len(found) == len(expected), f"{len(found)}/{len(expected)} of {len(labels)} items"
    if kind == "diagnostics":
        diags = r.diagnostics(name)
        errors = [d["message"][:90] for d in diags if d.get("severity", 1) == 1]
        analyzed = name.endswith(".kt") or r.owner(name) is not r.kotlin
        if not analyzed:
            return False, f"not analyzed ({len(diags)} diagnostics from kotlin-lsp on a .java file)"
        return not errors, f"{len(errors)} errors: {errors[:3]}"
    raise ValueError(kind)


def summarize(locs: list) -> str:
    out = []
    for l in locs[:4]:
        uri, rng = loc_parts(l)
        short = uri.rsplit("/", 1)[-1] if uri.startswith("file:") else uri[:70]
        out.append(f"{short}:{rng['start']['line'] + 1}")
    return ", ".join(out) or "none"


def pct(values: list[float], p: float) -> float:
    if not values:
        return float("nan")
    values = sorted(values)
    k = (len(values) - 1) * p
    lo, hi = int(k), min(int(k) + 1, len(values) - 1)
    return values[lo] + (values[hi] - values[lo]) * (k - lo)


def wait_ready(r: Router, ws: Ws, t0: float, timeout: float = 600) -> dict:
    """Time to first correct result on each language's own server, then until idle."""
    probes = {
        "kotlin": ("DiscountService.kt", "val subtotal = order.subtotal()", "subtotal()", "subtotal"),
        "java": ("CheckoutService.java", "Order order = orders.create(req);", "create", "create"),
    }
    first: dict[str, float | None] = {k: None for k in probes}
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline and any(v is None for v in first.values()):
        for k, (name, at, tok, target) in probes.items():
            if first[k] is not None:
                continue
            try:
                srv = r.owner(name)
                locs = as_list(srv.request("textDocument/definition", {
                    "textDocument": {"uri": path_to_uri(ws.path(name))}, "position": ws.pos(name, at, tok)}, timeout=30))
                if any(matches(ws, *loc_parts(l), T[target]) for l in locs):
                    first[k] = time.monotonic() - t0
            except (LspError, TimeoutError):
                pass
        if r.option == "A" and first["kotlin"] is not None and time.monotonic() - t0 > first["kotlin"] + 60:
            break  # Java-anchored definitions never answer on kotlin-lsp; stop waiting
        time.sleep(0.5)
    # Then wait for the import/indexing to settle: kotlin-lsp's workspaceImportState, JDT's ServiceReady.
    def kotlin_done():
        return any(m == "intellij/workspaceImportState" and p.get("phase") == "FINISHED" for _, m, p in r.kotlin.notifications)

    def jdt_done():
        return r.jdt is None or any(m == "language/status" and p.get("type") == "ServiceReady" for _, m, p in r.jdt.notifications)

    while time.monotonic() < deadline and not (kotlin_done() and jdt_done()):
        time.sleep(0.5)
    settled = time.monotonic() - t0
    time.sleep(5)
    return {"first_kotlin_result_s": first["kotlin"], "first_java_result_s": first["java"], "settled_s": settled}


def edit_scenario(r: Router, ws: Ws, option: str, run: Path) -> dict:
    """Add a Kotlin function and call it from Java; see what the Java side knows, then compile."""
    kt = ws.path("DiscountService.kt")
    java = ws.path("CheckoutService.java")
    kt_text = kt.read_text()
    new_fn = "\n    fun loyaltyBonus(order: Order): BigDecimal = order.subtotal().percent(config.loyaltyPercent)\n"
    kt_text2 = kt_text.replace("\n    /** The names of the rules", new_fn + "\n    /** The names of the rules", 1)
    kt.write_text(kt_text2)
    r.kotlin.did_change(str(kt), 2, kt_text2)
    r.kotlin.did_save(str(kt), kt_text2)
    r.kotlin.did_change_watched([(str(kt), 2)])
    java_text = java.read_text()
    java_text2 = java_text.replace("order.applyDiscount(discount);", "order.applyDiscount(discount.add(discounts.loyaltyBonus(order)));", 1)
    java.write_text(java_text2)
    owner = r.owner("CheckoutService.java")
    owner.did_change(str(java), 2, java_text2)
    owner.did_save(str(java), java_text2)
    pos = ws.pos("CheckoutService.java", "discounts.loyaltyBonus(order)", "loyaltyBonus")
    target = ("DiscountService.kt", "fun loyaltyBonus(")

    def probe():
        try:
            locs = r.definition("CheckoutService.java", pos)
            nav = any(matches(ws, *loc_parts(l), target) for l in locs)
        except (LspError, TimeoutError):
            nav = False
        diags = r.diagnostics("CheckoutService.java")
        errs = [d["message"] for d in diags if d.get("severity", 1) == 1]
        return nav, errs

    out: dict = {}
    t = time.monotonic()
    nav = clean = None
    errs: list = []
    while time.monotonic() - t < 30:
        n, errs = probe()
        if n and nav is None:
            nav = time.monotonic() - t
        if not errs and clean is None and option != "A":
            clean = time.monotonic() - t
        if nav is not None and (clean is not None or option == "A"):
            break
        time.sleep(0.5)
    out["no_compile"] = {"definition_ok_after_s": nav, "java_clean_after_s": clean, "java_errors": errs[:3]}
    if option == "A":
        return out
    # Compile-on-save: the Kotlin compile only, then tell JDT LS which class files changed.
    t = time.monotonic()
    # A lifecycle compile: `kotlin:compile` alone cannot resolve checkout-core from the reactor.
    proc = subprocess.run(["nice", "-n", "19", "./mvnw", "-q", "-o", "-B", "compile", "-pl", "checkout-app", "-am"],
                          cwd=ws.root, env=ENV, capture_output=True, text=True)
    compile_s = time.monotonic() - t
    compile_errors = [l for l in proc.stdout.splitlines() if l.startswith("[ERROR] /")][:3]
    changed = [(str(p), 2) for p in (ws.root / "checkout-app/target/classes").rglob("DiscountService*.class")]
    if option == "Bstar":
        kotlin_classes(ws.root)
        changed = [(str(p), 2) for p in (ws.root / "checkout-app/target/coqo-kotlin-classes").rglob("DiscountService*.class")]
    r.jdt.did_change_watched(changed)
    t2 = time.monotonic()
    nav = clean = None
    while time.monotonic() - t2 < 30:
        n, errs = probe()
        if n and nav is None:
            nav = time.monotonic() - t2
        if not errs and clean is None:
            clean = time.monotonic() - t2
        if nav is not None and clean is not None:
            break
        time.sleep(0.25)
    out["after_kotlin_compile"] = {"compile_s": round(compile_s, 2), "compile_rc": proc.returncode,
                                   "compile_errors": compile_errors, "definition_ok_after_s": nav,
                                   "java_clean_after_s": clean, "java_errors": errs[:3]}
    return out


def main() -> None:
    option, fixture, out = sys.argv[1], Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve()
    reuse = "--reuse-ws" in sys.argv
    out.mkdir(parents=True, exist_ok=True)
    run = out / "run"
    if not reuse and run.exists():
        shutil.rmtree(run)
    run.mkdir(exist_ok=True)
    ws_dir = out / "ws" / "checkout-service"
    res: dict = {"option": option, "reuse": reuse}
    if not reuse:
        res["mvn_test_compile_s"] = round(prepare_ws(fixture, ws_dir), 1)
    else:
        # A restart: keep target/, the IDE metadata and the servers' indexes; restore the sources.
        for module in ("checkout-core", "checkout-app"):
            shutil.rmtree(ws_dir / module / "src")
            shutil.copytree(fixture / module / "src", ws_dir / module / "src")
        subprocess.run(["nice", "-n", "19", "./mvnw", "-q", "-o", "-B", "test-compile"], cwd=ws_dir, env=ENV)
    if option == "Bstar":
        kotlin_classes(ws_dir)
    ws = Ws(ws_dir)

    t0 = time.monotonic()
    kotlin = start_kotlin(ws_dir, run)
    jdt = start_jdtls(ws_dir, run, glue=(option == "Bstar")) if option != "A" else None
    r = Router(option, ws, kotlin, jdt)
    r.open_all()
    ready = wait_ready(r, ws, t0)
    if option == "Bstar" and add_kotlin_lib_to_classpath(ws_dir):
        # First start: m2e has just written .classpath. Add the Kotlin library and let JDT LS reload it.
        jdt.did_change_watched([(str(ws_dir / m / ".classpath"), 2) for m in ("checkout-core", "checkout-app")])
        time.sleep(10)
        ready["classpath_glue_added"] = True
    res["ready"] = ready
    res["classes_after_start"] = sorted(
        str(p.relative_to(ws_dir)) for p in ws_dir.rglob("target/classes/**/*.class"))

    # Correctness (one pass), then warm latency (repeats).
    results = []
    for case in CASES:
        t = time.perf_counter()
        try:
            ok, detail = run_case(r, ws, case)
        except Exception as e:  # noqa: BLE001
            ok, detail = False, f"error: {e}"[:300]
        results.append({"id": case[1], "kind": case[0], "ok": ok, "ms": round((time.perf_counter() - t) * 1000, 1), "detail": detail})
        print(f"{'PASS' if ok else 'fail'} {case[1]:52s} {detail[:150]}", flush=True)
    res["cases"] = results
    res["score"] = f"{sum(c['ok'] for c in results)}/{len(results)}"

    lat: dict[str, list[float]] = {}
    for _ in range(WARM_REPEATS):
        for case in CASES:
            if case[0] in ("diagnostics",):
                continue
            t = time.perf_counter()
            try:
                run_case(r, ws, case)
            except Exception:  # noqa: BLE001
                continue
            lat.setdefault(case[0], []).append((time.perf_counter() - t) * 1000)
    allv = [v for vs in lat.values() for v in vs]
    res["warm_ms"] = {k: {"p50": round(pct(v, 0.5), 1), "p95": round(pct(v, 0.95), 1), "n": len(v)} for k, v in lat.items()}
    res["warm_ms"]["all"] = {"p50": round(pct(allv, 0.5), 1), "p95": round(pct(allv, 0.95), 1), "n": len(allv)}
    res["rss_mb"] = {"kotlin-lsp": kotlin.rss_kb() // 1024, "jdtls": jdt.rss_kb() // 1024 if jdt else 0}
    res["peak_rss_mb"] = {"kotlin-lsp": kotlin.peak_rss_kb // 1024, "jdtls": jdt.peak_rss_kb // 1024 if jdt else 0}

    try:
        res["edit"] = edit_scenario(r, ws, option, run)
    except Exception as e:  # noqa: BLE001
        res["edit"] = {"error": str(e)[:300]}
    res["classes_after_edit"] = len(list(ws_dir.rglob("target/classes/**/*.class")))
    kotlin.stop()
    if jdt:
        jdt.stop()
    (out / "results.json").write_text(json.dumps(res, indent=2))
    print(json.dumps({k: v for k, v in res.items() if k not in ("cases", "classes_after_start")}, indent=2))


if __name__ == "__main__":
    main()
