"""Measure one audit process with synthetic PCM. Use fresh profiles only."""
from gui import UI,ROOT,EXE,Path
import json,subprocess as sp,time,sys
def sample(u,mode):
 start=time.monotonic();v=u("state")
 data=json.loads(sp.check_output(['pwsh.exe','-NoProfile','-NonInteractive','-File',str(Path(__file__).with_name('sample.ps1')),str(u.proc.pid)],creationflags=sp.CREATE_NO_WINDOW))
 end=u('state')
 for k in ('sent','received'):data[k+'_Bps']=round((end[k]-v[k])/(time.monotonic()-start))
 print(mode,json.dumps(data),flush=True)
def peer(label):
 p=UI(EXE,label)
 if '--lan' in sys.argv:
  try:
   p('act','settings')
   if not p('state')['local']: p('click',294,350)
   assert p('state')['local']
   assert not p('act','apply')['panel']
  finally: p.finish()
  p=UI(EXE,label,reopen=p.dir)
 return p

def main():
 count=int(sys.argv[1]) if len(sys.argv)>1 else 8
 assert 2<=count<=8
 peers=[]
 try:
  for i in range(count):
   p=peer('user'+str(i));peers.append(p);p('synthetic',['Матча','Земляника','Вишня','Чай','Кофе','Мята','Какао','Персик'][i])
  a,b=peers[:2]
  for index,u in enumerate(peers):
   u('act','invite');route=u('clip')['text'];assert route.startswith('PTI2.')
   for j,p in enumerate(peers):
    if index!=j:p('route',route)
  for p in peers:p.wait(lambda v:v['mesh']==count-1,timeout=60)
  print('PASS authenticated edges',count*(count-1)//2)
  a('act','new-room');a('room-name','Клуб друзей');a('pick-all');a('act','group-apply')
  for p in peers[1:]:
   p.wait(lambda v:v['rooms']==1);p('select-room');p('act','join')
  for p in peers:p.wait(lambda v:v['members']==count)
  a('select-room');a('click',515,620);a('type','Доброе утро!');a('key','enter')
  b.wait(lambda v:v['messages']==1)
  sample(a,'chat')
  print('QUIC links before dial', [p('state')['mesh'] for p in peers],flush=True)
  for p in peers:p.wait(lambda v:v['mesh']==count-1,timeout=18)
  a('act','call')
  for i,p in enumerate(peers[1:],1):
   p.wait(lambda v:v['stage']==2,timeout=18)
   print('ring',i,flush=True)
   p('act','answer')
  for p in peers:p.wait(lambda v:v['cards']==count and v['received']>400)
  a('talk-snap','friends',delay=.8)
  sample(a,f'voice{count}')
  a('ptt','wait');time.sleep(.6);n=a('state')['sent'];time.sleep(.5);assert a('state')['sent']==n
  a('ptt','off');a.wait(lambda v:v['sent']>n+200)
  print("PASS push-to-talk gate")
  if count in [2,3]:
   a("restore");a('talk','screen');a('talk','preview-own');a.wait(lambda v:v.get('surface',0)>0)
   a('talk','broadcast');b.wait(lambda v:v.get('surface',0)>0)
   sample(a,f'window-share{count}');sample(b,'view')
   a('talk','stop')
  a('act','end');time.sleep(.5)
  if count>2:
   before=b('state')['received'];b.wait(lambda v:v['received']>before+200)
   print("PASS creator departure")
  for p in peers[1:]:p('act','end')
  time.sleep(1.5);sample(a,'after')
 except Exception:
  for i,p in enumerate(peers):
   if p.proc.poll() is None:
    v=p('state')
    print('peer',i,{k:v.get(k) for k in ('mesh','members','stage','cards','received','problem','note')})
  raise
 finally:
  for p in peers:p.finish()
if __name__=="__main__":main()