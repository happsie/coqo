from notes.parser import Task, parse


def test_open_and_done_tasks():
    assert parse("- [ ] buy milk\n- [x] call Bob") == [
        Task("buy milk", False),
        Task("call Bob", True),
    ]


def test_other_lines_are_skipped():
    assert parse("# Today\n\nsome text\n- [ ] write") == [Task("write", False)]
