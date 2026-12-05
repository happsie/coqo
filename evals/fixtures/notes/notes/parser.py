"""Parse a Markdown to-do list into tasks."""

from dataclasses import dataclass


@dataclass
class Task:
    text: str
    done: bool


def parse(text):
    """The tasks in `text`: lines such as `- [ ] buy milk` or `- [x] call Bob`."""
    tasks = []
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("- ["):
            continue
        done = line[3:4].lower() == "x"
        tasks.append(Task(text=line[5:].strip(), done=done))
    return tasks
