"""Isolated Windows profiles, no clipboard or user data. Both EXEs need ui-audit."""
import os
from gui import UI, EXE, Path

old = Path(os.environ["PT_PREVIOUS_AUDIT"]).resolve(strict=True)
a = UI(old, "pending-sender")
b = UI(old, "pending-recipient")
try:
    mine, other = (p("test-id")["text"] for p in (a, b))
    assert mine != other
    a("act", "add")
    a("type", other, delay=.15)
    a("act", "request")
    b.wait(lambda v: v["peers"] == 1)
    b("select")
    assert b("state")["status"] == 1
    b.finish()
    b = UI(EXE, "new-recipient", reopen=b.dir)
    b("select")
    assert b("test-id")["text"] == other and b("state")["status"] == 1
    b("act", "accept")
    for p in (a, b):
        p.wait(lambda v: v["online"] and v["status"] == 2)
    print("PASS migrated incoming, old sender and new receiver negotiated", flush=True)
    b("click", 470, 610)
    b("type", "beta interop")
    b("key", "enter")
    a.wait(lambda v: v["messages"] == 1)
    a.finish()
    a = UI(EXE, "new-sender", reopen=a.dir)
    a("select")
    assert a("test-id")["text"] == mine
    a.wait(lambda v: v["online"] and v["messages"] == 1 and v["peers"] == 1)
    a("click", 470, 610)
    a("type", "after upgrade")
    a("key", "enter")
    b.wait(lambda v: v["messages"] == 2)
    print("PASS upgraded both, preserved IDs, single contact and two-way history")
finally:
    a.finish()
    b.finish()


def isolated_decision(decision, expected):
    sender = UI(EXE, "sender")
    recipient = UI(EXE, "recipient")
    try:
        sender("act", "add")
        sender("type", recipient("test-link")["text"])
        sender("act", "request")
        recipient.wait(lambda v: v["peers"] == 1)
        recipient("select")
        assert recipient("state")["status"] == 1
        sender("act", "retry-contact")
        sender("act", "retry-contact")
        if decision == "decline":
            recipient("act", decision)
        else:
            sender("act", decision)
        for client, status in zip((sender, recipient), expected):
            client.wait(lambda v: v["peers"] == 1 and v["status"] == status)
        print("PASS repeated delivery and", decision, flush=True)
    finally:
        sender.finish()
        recipient.finish()


isolated_decision("cancel-request", (7, 7))
isolated_decision("decline", (5, 4))
