# Spike S1: Java and Kotlin navigation in one Maven project (issue #8)

This is the throwaway prototype behind [ADR 0041](../../adr/0041-jvm-mixed-navigation.md). It isn't part of the Coqo workspace, and CI doesn't run it. It talks LSP directly and uses only the Python standard library. It doesn't depend on #47's LSP crate.

| File | What it is |
|---|---|
| `lsp.py` | A minimal LSP client over stdio. It frames messages and answers the server's own requests (`workspace/configuration` and the rest). It keeps the latest diagnostics and measures each server's RSS across its whole process tree. |
| `cases.py` | The 36 fixed cases over [`fixtures/checkout-service`](../../../fixtures/checkout-service/), in both directions: definition, references, implementations, type and call hierarchy, workspace symbols, and completion and diagnostics as sanity checks. |
| `run.py` | Runs one option end to end. It copies the fixture and runs `mvnw test-compile`, then starts the servers and records cold start, correctness, warm latency (repeats) and RSS. It ends with the edit scenario. It writes `results.json`. |
| `report.py` | Turns the result files into the tables in [`results.md`](results.md). |
| `s1-batch.sh` | For each option, a cold run and then a restart, followed by the report. |
| `m2e_update.py` | Checks that m2e keeps Coqo's Kotlin library entry in `.classpath` when the project is updated from a changed pom. |
| `jdt-noscrub.prefs` | JDT core preferences, passed through `java.settings.url`, that stop JDT LS from deleting the Kotlin compiler's output in `target/classes`. |
| `m2e-lifecycle-mapping.xml` | An m2e lifecycle mapping, passed through `java.configuration.maven.lifecycleMappings`, that makes m2e ignore `kotlin-maven-plugin`. |

The options:

- **A**: JetBrains kotlin-lsp alone. Both `.kt` and `.java` files go to it.
- **B**: JDT LS for `.java` and kotlin-lsp for `.kt`, routed by file, as PLAN §7.2 described it.
- **Bstitch** (B+s): B plus the stitching only, with JDT LS as shipped.
- **Bstar** (B\*): B plus Coqo's glue. It turns off the output-folder scrub, puts the Kotlin compiler's classes on JDT LS's classpath as a library, and stitches the answers of the two servers together (`Router` in `run.py`).

## Run

You need a JDK 21 for the project and Maven, a Java 25 runtime for JDT LS 1.63, and the two servers. Put them outside the repository, never under `~/.claude`:

```sh
export S1_TOOLS=$HOME/coqo-spike-tools   # the scripts' default
T=$S1_TOOLS
mkdir -p $T && cd $T
curl -L -o jdk21.tgz "https://api.adoptium.net/v3/binary/latest/21/ga/linux/x64/jdk/hotspot/normal/eclipse"
mkdir jdk21 && tar -xzf jdk21.tgz -C jdk21 --strip-components=1
curl -LO https://download.jetbrains.com/language-server/kotlin-server/271.3588.0/kotlin-server-271.3588.0.tar.gz
mkdir kotlin-lsp && tar -xzf kotlin-server-271.3588.0.tar.gz -C kotlin-lsp
curl -LO https://download.eclipse.org/jdtls/milestones/1.63.0/jdt-language-server-1.63.0-202610191322.tar.gz
mkdir jdtls && tar -xzf jdt-language-server-1.63.0-202610191322.tar.gz -C jdtls

# One option. JDT LS runs on the Java 25 runtime in S1_JAVA25.
export S1_JAVA25=/usr/lib/jvm/java-25-openjdk
python3 -I run.py Bstar <repo>/fixtures/checkout-service $T/results/Bstar
# Every option, cold and restart, then the tables in $T/results/results.md:
./s1-batch.sh <repo>/fixtures/checkout-service
# Does m2e keep the Kotlin library entry when the pom changes? (after a B* run)
python3 -I m2e_update.py $T/results/Bstar
```

`results.md` and `raw/*.json` are the output of the runs behind the ADR, with the tools path replaced by `$S1_TOOLS`.

The runs write only into the results folder: a copy of the fixture, the servers' data and config directories, and their logs. kotlin-lsp also keeps its index under `~/.cache/JetBrains/IntelliJServer/`.
