"""Two isolated clients. Count only calls that exchange audio bytes both ways."""
import json, subprocess as sp, sys, time
from measure import peer, Path

def report(n, peers):
    rows=[]
    for p in peers:
        cmd=['pwsh.exe','-NoProfile','-File',str(Path(__file__).with_name('resources.ps1')),str(p.proc.pid)]
        rows.append(json.loads(sp.check_output(cmd,creationflags=sp.CREATE_NO_WINDOW)))
    print(n,json.dumps(rows),flush=True)

if __name__ == '__main__':
    assert '--lan' in sys.argv
    count=int(sys.argv[1])
    peers=[]
    try:
        for label in ('callA','callB'):
            p=peer(label)
            peers.append(p)
            p('synthetic',label)
        a,b=peers
        x=a('test-invite')['text']
        y=b('test-invite')['text']
        a('route',y)
        b('route',x)
        for p in peers:
            p.wait(lambda v:v['mesh']==1)
            p('select')
        report(0,peers)
        for n in range(1,count+1):
            start=time.monotonic()
            before=[p('state')['received'] for p in peers]
            a('act','call')
            b.wait(lambda v:v['stage']==2 and v['cards']==2)
            b('act','answer')
            for p,base in zip(peers,before):
                p.wait(lambda v:v['stage']==3 and v['received']>base+800)
            (a if n%2 else b)('act','end')
            for p in peers:
                p.wait(lambda v:v['stage']==0 and v['cards']==0 and not v.get('mixers',0))
            if n in (1,10,25,50,75,count):
                report(n,peers)
            else:
                time.sleep(max(0,1.45-time.monotonic()+start))
        time.sleep(8)
        report('idle',peers)
        print('PASS',count)
    finally:
        for p in peers:
            p.finish()
