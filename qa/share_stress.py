"""One active voice call, repeated capture of the QA process's own window."""
from gui import UI, EXE, ROOT, Path
import os, time, shutil, subprocess as sp, json, sys

def create(i):
    label = f"load{i}"
    if "--lan" in sys.argv:
        from measure import peer
        return peer(label)
    if source := os.environ.get("PT_QA_FIXTURE"):
        # Copies of isolated two-client fixtures created by measure.py only.
        previous = Path((Path(source) / f"user{i}.dir").read_text(encoding="utf8"))
        assert previous.parent == Path(source) and previous.name.startswith(f"user{i}-")
        dest = ROOT / label
        shutil.copytree(previous / "sandbox", dest / "sandbox")
        return UI(EXE, label, reopen=dest)
    return UI(EXE, label)

def record(label):
    cmd = ["pwsh.exe","-NoProfile","-File",str(Path(__file__).with_name("resources.ps1")),str(a.proc.pid)]
    d = json.loads(sp.check_output(cmd, creationflags=sp.CREATE_NO_WINDOW))
    cmd[-1]=str(b.proc.pid)
    d['viewer']=json.loads(sp.check_output(cmd,creationflags=sp.CREATE_NO_WINDOW))
    state = a('state')
    if pid := state.get('capture_pid',0):
        cmd[-1]=str(pid)
        d['child']=json.loads(sp.check_output(cmd, creationflags=sp.CREATE_NO_WINDOW))
    for k in ['capture_workers','mixers','held_frames','surface']:
        if k in state: d[k]=state[k]
    print(label, json.dumps(d), flush=True)

def wait_for(u, check, timeout=12):
    until=time.monotonic()+timeout
    while time.monotonic()<until:
        if check(u('state',delay=.05)):return
    raise TimeoutError('media state')

a,b=create(0),create(1)
try:
    for p in (a,b): p('synthetic','Чай')
    if '--lan' in sys.argv or not os.environ.get('PT_QA_FIXTURE'):
        x=a('test-invite')['text'];y=b('test-invite')['text']
        a('route',y);b('route',x)
    for p in (a,b):p.wait(lambda v:v['mesh']==1);p('select')
    record('idle')
    a('act','call');b.wait(lambda v:v['stage']==2 and v['cards']==2)
    b('act','answer');a.wait(lambda v:v['stage']==3 and v['received']>400)
    a('restore');record('voice')
    count=int(sys.argv[1]) if len(sys.argv)>1 else 50
    for i in range(1,count+1):
        a('talk','screen');a('talk','preview-own')
        wait_for(a,lambda v:v['surface']>0)
        a('talk','broadcast')
        wait_for(b,lambda v:v['surface']>0)
        if i in (1,25,50,100): record('active-'+str(i))
        a('talk','stop')
        for p in (a,b):wait_for(p,lambda v:v['surface']==0)
        wait_for(a,lambda v:v.get('capture_workers',0)==0)
        if i in (1,2,5,10,15,20,25,30,35,40,45,50,60,70,80,90,100,count):
            time.sleep(.45);record('stopped-'+str(i))
    a('act','end')
    for p in (a,b):wait_for(p,lambda v:v['stage']==0 and v['cards']==0)
    time.sleep(3);record('end')
    time.sleep(12);record('end+15')
    print('PASS',count,'WGC start, preview, remote frame, stop and release checks')
finally:
    a.finish();b.finish()
