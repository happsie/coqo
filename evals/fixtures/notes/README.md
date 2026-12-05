# notes

A small Markdown to-do list parser, used as a fixture by Coqo's agent evals (`docs/evals.md`).

```python
from notes.parser import parse

parse("- [ ] buy milk\n- [x] call Bob")
```

Run the tests with `python -m pytest`.
