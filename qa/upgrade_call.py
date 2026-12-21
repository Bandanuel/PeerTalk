"""Use disposable 0.3.0 fixtures created by measure.py, never a live data folder."""
import os
import shutil
from gui import EXE, ROOT, Path, UI

old = Path(os.environ["PT_030_EXE"]).resolve(strict=True)
fixture = Path(os.environ["PT_QA_FIXTURE"]).resolve(strict=True)
assert fixture.name.startswith("PeerTalk-QA-")


def profile(n):
    label = f"user{n}"
    src = Path((fixture / (label + ".dir")).read_text(encoding="utf8")).resolve(strict=True)
    assert src.parent == fixture and src.name.startswith(label + "-")
    target = ROOT / label
    shutil.copytree(src / "sandbox", target / "sandbox")
    return target


def call(a, b):
    for p in (a, b):
        p("synthetic", "Чай")
        p.wait(lambda v: v["mesh"] == 1)
        p("select")
    a("act", "call")
    b.wait(lambda v: v["stage"] == 2)
    b("act", "answer")
    for p in (a, b):
        p.wait(lambda v: v["stage"] == 3 and v["received"] > 500)
    a("act", "end")
    for p in (a, b):
        p.wait(lambda v: v["stage"] == 0)


a = UI(old, "left", reopen=profile(0))
b = UI(old, "right", reopen=profile(1))
try:
    for p in (a, b):
        p.wait(lambda v: v["mesh"] == 1)
        p("select-room")
    initial = [(p("state")["mine"], p("state")["messages"]) for p in (a, b)]
    assert all(count > 0 for _, count in initial)
    a.finish()
    a = UI(EXE, "new-left", reopen=a.dir)
    a("select-room")
    assert (a("state")["mine"], a("state")["messages"]) == initial[0]
    call(a, b)
    print("PASS 0.4 to 0.3 two-way media and hangup")
    b.finish()
    b = UI(EXE, "new-right", reopen=b.dir)
    b("select-room")
    assert (b("state")["mine"], b("state")["messages"]) == initial[1]
    call(b, a)
    print("PASS both 0.3 profiles migrated with same IDs and history count, call re-established")
finally:
    a.finish()
    b.finish()
