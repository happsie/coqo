"""Does m2e keep Coqo's Kotlin library entry when JDT LS updates the project from the pom?

    python3 -I m2e_update.py <results/Bstar dir>
"""

import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import run  # noqa: E402
from lsp import path_to_uri  # noqa: E402

out = Path(sys.argv[1]).resolve()
ws = out / "ws" / "checkout-service"
rundir = out / "run"
jdt = run.start_jdtls(ws, rundir, glue=True)
deadline = time.monotonic() + 120
while time.monotonic() < deadline and not any(
        m == "language/status" and p.get("type") == "ServiceReady" for _, m, p in jdt.notifications):
    time.sleep(0.5)
before = {m: "coqo-kotlin-classes" in (ws / m / ".classpath").read_text() for m in ("checkout-core", "checkout-app")}
for m in ("checkout-core", "checkout-app"):
    pom = ws / m / "pom.xml"
    pom.write_text(pom.read_text().replace("</name>", "</name>\n  <description>touched</description>", 1))
    jdt.did_change_watched([(str(pom), 2)])
    jdt.notify("java/projectConfigurationUpdate", {"uri": path_to_uri(pom)})
time.sleep(30)
after = {m: "coqo-kotlin-classes" in (ws / m / ".classpath").read_text() for m in ("checkout-core", "checkout-app")}
print("entry before update:", before, "after update:", after)
jdt.stop()
