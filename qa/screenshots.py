"""Windows only. Uses isolated profiles, synthetic audio and the sender's own client area."""
from gui import UI, EXE, Path
import os, shutil, time

def capture(lang):
    os.environ['PT_QA_LANG'] = lang
    ru = lang == "ru"
    out = Path("release-materials/screenshots/windows") / lang
    out.mkdir(parents=True, exist_ok=True)
    clients = []
    def shot(p, name, talk=False):
        p("talk-snap" if talk else "snap", name, delay=.65)
        shutil.copyfile(p.dir / (name+".png"), out / (name+".png"))
        print("Captured", lang, name, flush=True)

    def send(p, msg):
        p("click", 470, 610, delay=.3)
        assert p("type", msg)["draft"]==msg
        p("key", "enter")
        time.sleep(.45)

    try:
        for name in (["Мира", "Алексей", "Яна"] if ru else ["Mira", "Alex", "Jess"]):
            p = UI(EXE, "demo")
            clients.append(p)
            p("synthetic", name)
        a,b,c = clients
        shot(a, "home")
        for panel, name in [("add", "add-contact"), ("settings", "privacy"), ("voice", "audio")]:
            assert a("act", panel)["panel"]
            shot(a, name)
            a("key", "esc")
            assert not a("state")["panel"]
        for p,q in ((a,b), (b,a)):
            p("route", q("test-invite")["text"])
        for p in (a,b):
            p.wait(lambda v:v["mesh"]==1)
            p("select")
            p.wait(lambda v:v["status"]==2 and v["online"])
        send(a, "Привет! Увидимся в субботу?" if ru else "Hey! Still up for a walk on Saturday?")
        b.wait(lambda v:v["messages"]==1)
        send(b, "Да! Давай у моста в десять." if ru else "Yes! Meet by the bridge at ten?")
        a.wait(lambda v:v["messages"]==2)
        send(a, "Договорились. Захвачу чай." if ru else "Sounds good. I’ll bring tea.")
        b.wait(lambda v:v["messages"]==3)
        shot(a, "chat")
        a("act", "call")
        b.wait(lambda v:v["stage"]==2)
        b("act", "answer")
        a.wait(lambda v:v["stage"]==3 and v["received"]>400)
        shot(a, "call", True)
        a("restore")
        a("talk", "screen")
        a("talk", "preview-own")
        a.wait(lambda v:v.get("surface",0)>0)
        a("talk","broadcast")
        b.wait(lambda v:v.get("surface",0)>0)
        shot(b, "share", True)
        a("talk","stop")
        a("act","end")
        for p in (a,b):
            p.wait(lambda v:v["stage"]==0)
            p("route",c("test-invite")["text"])
            c("route",p("test-invite")["text"])
        for p in clients:
            p.wait(lambda v:v["mesh"]==2)
        a("act","new-room")
        a("room-name","Прогулки" if ru else "Weekend walks")
        a("pick-all")
        a("act","group-apply")
        for p in (b,c):
            p.wait(lambda v:v["rooms"]==1)
            p("select-room")
            p("act","join")
        for p in clients:
            p.wait(lambda v:v["members"]==3)
            p("select-room")
        send(a, "В субботу гуляем у реки. Кто с нами?" if ru else "Riverside walk this Saturday. Who’s in?")
        send(b, "Я приду к десяти." if ru else "I’ll be there at ten.")
        send(c, "Я тоже! Возьму фотоаппарат." if ru else "Count me in! I’ll bring my camera.")
        a.wait(lambda v:v["messages"]>=3)
        shot(a, "group")
        a("act","call")
        for p in (b,c):
            p.wait(lambda v:v["stage"]==2)
            p("act","answer")
        a.wait(lambda v:v["cards"]==3 and v["received"]>400)
        shot(a, "group-call", True)
        a("act","end")
    finally:
        for p in clients:
            p.finish()

for lang in ("en","ru"):
    capture(lang)
