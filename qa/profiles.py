"""Windows UI audit, two automatic-mode clients. Does not use the desktop clipboard."""
import os
from gui import UI, EXE, Path


def check():
    old = os.getenv("PT_PREVIOUS_AUDIT")
    a = UI(Path(old).resolve(strict=True) if old else EXE, "first")
    b = None
    try:
        initial = a("state")["mine"]
        path = a.dir
        key = path / "sandbox" / "default" / "keys.dpapi"
        protected = key.read_bytes()
        a.finish()
        a = UI(EXE, "updated", reopen=path)
        assert a("state")["mine"] == initial and key.read_bytes() == protected
        print("PASS reopen with unchanged protected key", flush=True)
        b = UI(EXE, "second")
        a("synthetic", "Мой профиль")
        b("synthetic", "Мой профиль")
        own, other = (p("test-id")["text"] for p in (a, b))
        assert len(own) == len(other) == 66 and own != other
        a("act", "id")
        assert a("state")["panel"] == "id"
        a("key", "esc")
        a("act", "add")
        a("type", b("test-link")["text"], delay=.15)
        assert a("state")["preview"] == other
        a("key", "a", "ctrl")
        a("type", own, delay=.15)
        assert a("state")["preview"] == "Это ваш ID"
        a("act", "request")
        assert a("state")["peers"] == 0
        a("key", "a", "ctrl")
        a("type", other[:-1])
        assert "Нужен полный ID" in a("state")["preview"]
        a("key", "a", "ctrl")
        a("type", other.lower().replace("-", "- "))
        v = a("state")
        assert v["preview"] == other and v["valid"] and not v["same"]
        a("act", "request")
        b.wait(lambda v: v["peers"] == 1)
        b("select")
        assert b("state")["status"] == 1
        b("act", "accept")
        for p in (a, b):
            p.wait(lambda v: v["online"] and v["status"] == 2)
        print("PASS distinct full IDs, self and partial rejected, formatted ID accepted", flush=True)
        for i, (sender, receiver) in enumerate(((a, b), (b, a))):
            sender("click", 470, 610)
            sender("type", "Привет " + str(i))
            sender("key", "enter")
            receiver.wait(lambda v: v["messages"] == i+1)
        print("PASS two-way text in automatic mode", flush=True)
        a("act", "id")
        a("act", "profiles")
        assert a("state")["panel"] == "profiles"
        a("act", "new-profile")
        assert a("state")["panel"] == "confirm"
        a("act", "confirm")
        a.proc.wait(timeout=8)
        a = UI(EXE, "separate", reopen=path)
        assert a("test-id")["text"] not in (own, other) and a("state")["peers"] == 0
        a("act", "id")
        a("act", "profiles")
        a("act", "switch/default")
        a.proc.wait(timeout=8)
        a = UI(EXE, "restored", reopen=path)
        assert a("test-id")["text"] == own
        a("select")
        a.wait(lambda v: v["online"] and v["messages"] == 2)
        print("PASS empty separate profile, old ID, history and reconnection", flush=True)
    finally:
        a.finish()
        if b is not None:
            b.finish()


if __name__ == "__main__":
    check()
