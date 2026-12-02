# python-app

A small Python package for the Python language servers' real-server tests
(`crates/lsp-client/tests/python.rs`, and the checklist in
`crates/coqod/tests/real_servers/python.rs`), issue #628.

- `src/shop/gateways.py`: `PaymentGateway` is an abstract class with two
  implementations, `ArrayGateway` and `LoggingGateway` (go to
  implementation, references).
- `src/shop/models.py` uses [attrs](https://www.attrs.org) (MIT), a package
  installed in the project's virtualenv: an import that resolves only through
  the project's own interpreter, and a definition inside it.
- `src/shop/service.py` uses the standard library (`json`, `decimal`).
- `pyproject.toml` has a `[tool.ruff]` table, so Ruff runs beside the type
  checker and formats.

No virtualenv is checked in: the tests make `.venv` with uv. By hand:

```sh
uv venv .venv && uv pip install --python .venv/bin/python attrs==26.1.0
.venv/bin/python -m pytest   # with pytest installed
```
