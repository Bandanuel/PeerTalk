"""Windows audit binary. No clipboard access or real profile data."""
from gui import UI, EXE
import os, struct
for lang in ("ru", "en"):
    os.environ["PT_QA_LANG"] = lang
    for scale in (1,1.25,1.5,1.75,2):
        p = UI(EXE, "scale", scale=scale)
        try:
            state = p("state")
            assert abs(state["size"][2] - scale) < .01
            for panel in ("settings","add","voice","backup"):
                assert p("act",panel)["panel"]
                if panel=="add":
                    p("type","PT-0",delay=.2)
                    assert ("Цифра" if lang=="ru" else "Invalid digit") in p("state")["preview"]
                p("key","tab")
                p("key","tab","shift")
                p.snap(panel)
                width,height = struct.unpack(">II",(p.dir/(panel+".png")).read_bytes()[16:24])
                assert width>0 and height>0
                p("key","esc")
                assert not p("state")["panel"]
            if scale==1:
                p("act","language")
                target="ru" if lang=="en" else "en"
                assert (p.dir/"sandbox"/"language").read_text()==target
                folder=p.dir
                p.finish()
                p=UI(EXE,"switched",reopen=folder)
                p("act","add")
                p("type","PT-0",delay=.2)
                v=p("state",delay=.4)
                assert ("Цифра" if lang=="en" else "Invalid digit") in v["preview"], (v["idlen"],v["panel"],v["preview"][:20])
            print("PASS",lang,scale,flush=True)
        finally:
            p.finish()
