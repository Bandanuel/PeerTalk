"""Opt-in Windows UI tests for a ui-audit binary. Replaces clipboard contents and uses temporary profiles."""
from pathlib import Path
import os,sys,json,time,tempfile,subprocess as sp
EXE=Path(os.environ['PT_AUDIT_EXE']).resolve(strict=True)
ROOT=Path(tempfile.mkdtemp(prefix="PeerTalk-QA-"))
print("Using isolated test profiles")

class UI:
 def __init__(self,exe,label,scale=1,reopen=None):
  self.dir=reopen or Path(tempfile.mkdtemp(prefix=label+'-',dir=ROOT))
  (ROOT/(label+'.dir')).write_text(str(self.dir),encoding='utf8')
  env=os.environ.copy();env["PT_AUDIT_DIR"]=str(self.dir);env['SLINT_SCALE_FACTOR']=str(scale)
  env.pop('PT_AUDIT_REOPEN',None)
  if reopen is not None:env['PT_AUDIT_REOPEN']='1'
  info=sp.STARTUPINFO();info.dwFlags|=sp.STARTF_USESHOWWINDOW;info.wShowWindow=0
  self.proc=sp.Popen([str(ROOT/exe)],cwd=ROOT,env=env,startupinfo=info,stdout=sp.DEVNULL,stderr=sp.DEVNULL)
  self('state')
 def __call__(self,*args,delay=0):
  if delay: time.sleep(delay)
  a=self.dir/'in.json';b=self.dir/'cmd.json'; res=self.dir/'state.json'
  a.write_text(json.dumps(args,ensure_ascii=False),encoding='utf8');a.replace(b)
  t=time.monotonic()
  while not res.exists():
   assert self.proc.poll() is None or args[0]=='quit',(args,self.proc.poll())
   if time.monotonic()-t>12:raise TimeoutError(str(args))
   time.sleep(.011)
  for _ in range(50):
   try:
    v=json.loads(res.read_text(encoding='utf8'));res.unlink()
    break
   except PermissionError:time.sleep(.02)
  else:raise RuntimeError('read failed')
  if 'failed' in v:raise RuntimeError(str(v))
  return v
 def wait(self,check,timeout=35):
  t=time.monotonic()
  while True:
   v=self('state',delay=.22)
   if check(v):return v
   if time.monotonic()-t>timeout: raise TimeoutError('UI state did not converge')
 def snap(self,name):
  return self("snap",name,delay=.12)
 def finish(self):
  if self.proc.poll()==None:
   try:self('quit');self.proc.wait(timeout=6)
   except Exception:self.proc.terminate()

def keyboard():
 a=UI(EXE,"fields")
 try:
  click=lambda x,y:a("click",x,y)
  key=lambda k,m="":a("key",k,m)
  state=lambda:a("state")
  def panel(name):assert state()["panel"]==name,(name,state()["panel"])
  def paste(t):
   key("a","ctrl");a("put",t);key("v","ctrl")
  click(208,24);click(247,61);panel("profile")
  paste("Я"*41);key("enter");assert '40' in state()["problem"]
  paste("Земляника 🍓");key("enter");assert state()["name"]=="Земляника 🍓"
  click(292,22);click(339,63);panel("add")
  paste("ABCD");key('home');key('right');key('del');key('end');key('left');key('back')
  assert state()['idlen']==2 and 'начинаться' in state()['preview']
  key('a','ctrl');key('c','ctrl');assert a('clip')['text']=='AD'
  key('x','ctrl');assert not state()['preview']
  key('z','ctrl');assert state()['idlen']==2 and 'начинаться' in state()['preview']
  key('y','ctrl');assert not state()['preview']
  key('v','ctrl');key('tab');key('tab','shift');a("type","PT-0")
  key("enter");assert 'Цифра' in state()['problem'],state()['problem']
  paste("PT-А");key("enter");assert 'Кириллица' in state()['problem']
  paste("PT-ABC");key("enter");assert "56" in state()["problem"]
  key("esc");panel("")
  click(130,201);a("decorated");click(665,302)
  v=a.snap("normalized");assert v['valid'] and v['same'] and v['preview']=='Это ваш ID'
  click(444,455);assert "Это ваш ID" in state()["problem"]
  key('esc');click(394,24);panel('settings')
  click(350,179);assert not state()["beep"]
  click(420,452);paste("http://test.invalid");click(453,582);assert "HTTPS" in state()["problem"]
  key("esc");click(394,24);panel("settings");click(350,179);click(453,582);panel("")
  click(394,24);assert not state()["beep"]
  click(403,490);paste("https://example.org/"+"f"*180);assert len(state()["discovery"])>180
  key("esc");click(960,668);panel("diagnostic")
  a("act","copy-diag");text=a("clip")["text"]
  assert "PeerTalk" in text and 'PT-' not in text and 'Земляника' not in text
  a("act","retry");key("esc");click(128,629);panel('id');key("esc")
  click(199,21);click(218,128);panel("backup");a('type','short');a("act","export")
  assert '12' in state()["problem"];key("esc")
  click(210,21);click(244,165);panel('about');key("esc")
  click(125,160);paste("нет такого контакта");assert state()['lookup']=="нет такого контакта"
  key('a','ctrl');key('back');assert not state()['lookup']
  a('close');assert not state()['visible'];a('restore');assert state()['visible']
  print("PASS keyboard, profile, settings, validation, menus, diagnostics, tray")
 finally:a.finish()

def pair():
 a=UI(EXE,'A')
 b=UI(EXE,'B')
 try:
  a("click",721,469)
  assert b("click",531,470)['panel']=='add'
  b('key','v','ctrl');v=b.snap('long')
  assert v['idlen']==66 and v['valid'] and v['parsed']==a('state')['mine']
  assert b('click',540,450)['peers']==1
  a.wait(lambda v:v['peers']==1)
  a('click',106,291)
  assert a.snap('incoming')['status']==1
  a('click',594,391)
  for u in (a,b):u.wait(lambda v:v["online"] and v["status"]==2)
  b("click",553,613);b("type","Привет 🍓");b("key","enter","shift");b("type","Matcha!");b("key","enter")
  assert a.wait(lambda v:v["messages"]==1)["last"][0]=="Привет 🍓\nMatcha!"
  a.snap("received")
  a('msg','actions',0);a('act','reply-one')
  a('type','Ответ');a('key','enter')
  assert b.wait(lambda v:v["messages"]==2)["last"][4]=="Привет 🍓 Matcha!"
  a("msg","actions",1);a("act","edit-one");a("key","a","ctrl");a("type","Исправлено");a("key","enter")
  assert b.wait(lambda v:v["last"][3]==1)["last"][0]=="Исправлено"
  a('msg','actions',1);a('act','delete-one');assert a('state')['panel']=='confirm'
  a("act","confirm");b.wait(lambda v:v["last"][0]=="Сообщение удалено")
  b("click",527,617);b("image")
  assert b("key","v","ctrl")["panel"]=="image"
  b('act','send-image')
  assert '.png' in a.wait(lambda v:v['messages']==3)['last'][0]
  a('click',446,615)
  for i in range(13):
   a("type",f"Строка {i} 💬");a("key","enter")
  b.wait(lambda v:v["messages"]==16)
  v=b('state',delay=.35);assert v['pinned'] and abs(v["y"]-v["max"])<2
  b("wheel",475,376,490);v=b("state",delay=.24)
  y=v['y'];assert not v['pinned']
  a("type","Новое");a("key","enter");b.wait(lambda v:v["messages"]==17)
  v=b.snap("past");assert not v['pinned'] and abs(v['y']-y)<1
  b("click",520,570);assert b("state",delay=.2)['pinned']
  b("click",739,80);b("type","Строка 11");assert b("state")['messages']==1
  b("key","esc");assert b("state")['messages']==17
  b('click',421,615);b('type','Черновик');b('size',388,500)
  b.snap("compact");b('click',24,82);b('click',88,293)
  assert b("state")['draft']=='Черновик'
  a.finish();b.wait(lambda v:not v['online'])
  b('size',994,682);b('click',451,616,delay=.3);b('image');b('key','v','ctrl')
  b("act","send-image");b.wait(lambda v:v['messages']==18)
  b('msg','actions',17);b('act','retry-one');assert b('state')['messages']==18
  b('msg','actions',17);b('act','cancel-file-one');b.wait(lambda v:v["messages"]==17)
  print("PASS GUI two profiles, clipboard, messages, reply, edit, delete, PNG, history, search, drafts, offline retry and cancel")
 finally:b.finish();a.finish()

def matrix():
 from struct import unpack
 for scale in [1,1.25,1.5,1.75,2]:
  a=UI(EXE,'dpi'+str(int(scale*100)),scale)
  try:
   for x,y in [(1280,720),(1366,768),(1920,1080),(2560,1440)]:
    for width in [x,x/2]:
     a("size",width/scale,y/scale)
     s=a("state",delay=.09);assert s["size"][2]==scale,s['size']
     name=f'{int(width)}x{y}'
     a('act','settings' if width!=x else 'add')
     v=a.snap(name)
     png=(a.dir/(name+".png")).read_bytes()
     w,h=unpack(">II",png[16:24]);print("window",width,y,scale,w,h,flush=True)
     assert abs(w-width)<=1 and abs(y-h)<=1
     a('key','esc');assert a('state')['panel']=='',a("state")['panel']
   a('size',300,240)
   a.snap('min')
   a('act','settings');a.snap('minset');a('wheel',147,149,-900);a.snap("scroll")
   a('key','esc');a('max',1);print('max',a.snap("max")['size'])
   a('max',0);a('min',1);a("restore",delay=.3);assert a('state',delay=.15)['visible']
  finally:a.finish()


def recovery(previous=None):
 # Cut the requesting client after receipt, then persist local acceptance.
 initial=previous or EXE
 a=UI(initial,'accepting');b=UI(initial,'requester')
 try:
  ma=a('state')['mine'];mb=b('state')['mine']
  if previous:
   a('act','copy');b('act','add');b('key','v','ctrl')
  else:
   b('act','add');b('type',a('test-id')['text'])
   assert b('state')['parsed']==ma
  b('act','request')
  a.wait(lambda v:v['peers']==1);a('select')
  expected='Ожидаем ответа' if previous else 'Доставлено · ждём принятия'
  b.wait(lambda v:v['status_text']==expected)
  b.proc.kill();b.proc.wait(timeout=5)
  a('act','accept');v=a('state',delay=.3)
  if previous:
   assert v['status']==2 and not v['online']
   a('click',420,620);a('type','Очередь до обновления');a('key','enter')
   assert a('state')['last'][2]==0
  else:assert v['status']==6 and not v['online']
  a.proc.kill();a.proc.wait(timeout=5)
  a=UI(EXE,'restarted-a',reopen=a.dir);a('select')
  b=UI(EXE,'restarted-b',reopen=b.dir);b('select')
  for u,old in [(a,ma),(b,mb)]:
   v=u.wait(lambda v:v['status']==2 and v['online'],timeout=55)
   assert v['mine']==old and v['peers']==1
  if previous:
   b.wait(lambda v:v['messages']==1 and v['last'][0]=='Очередь до обновления')
   a.wait(lambda v:v['last'][2]>0)
  a('act','diagnostic')
  for attempt in range(2):
   a('act','check')
   d=a.wait(lambda v:'Ответ на проверку получен' in v['diag'] or 'Ответ получен по TCP' in v['diag'],timeout=24)
  assert 'PT-' not in d['diag'] and 'Очередь до обновления' not in d['diag']
  a('key','esc')
  a('act','key');a('act','remove');a('act','confirm');a.wait(lambda v:v['shown']==0)
  print("PASS", "migration, original IDs and pending delivery" if previous else "interrupted accept, both processes restarted", "and probe, local removal")
 finally:a.finish();b.finish()

def incompatible(previous):
 a=UI(previous,'legacy');b=UI(EXE,'current')
 try:
  a('act','copy');b('act','add');b('key','v','ctrl');b('act','request')
  b('act','diagnostic')
  v=b.wait(lambda v:'Нужна версия 0.2' in v['diag'],timeout=40)
  assert not v['online'] and v['status']!=2
  print("PASS upgraded client reports incompatible protocol with 0.1.1")
 finally:a.finish();b.finish()

def controls():
 a=UI(EXE,'left');b=UI(EXE,'right')
 try:
  a.wait(lambda v:v['mine'])
  signed=a('test-network-link')['text']
  assert signed.startswith('peertalk://join/')
  b('act','add');b('type',signed);b("act","request")
  a.wait(lambda v:v['peers']==1);a('select')
  b.wait(lambda v:v['status_text']=='Доставлено · ждём принятия');b('act','cancel-request')
  a.wait(lambda v:v['status']==7)
  b('act','request-again');a.wait(lambda v:v['status']==1)
  a('act','decline');b.wait(lambda v:v['status']==5)
  a("act","request-again");b.wait(lambda v:v['status']==1)
  b('act','accept')
  a.wait(lambda v:v['online']);b.wait(lambda v:v['online'])
  a('act','key');a('act','block');a('act','confirm');a.wait(lambda v:v['status']==3)
  a('act','block');a.wait(lambda v:v['panel']=='confirm' and v['status']==3)
  a('act','confirm');a.wait(lambda v:v['online'])
  print("PASS invitation, cancel, renew, decline, reciprocal request, block, unblock")
 finally:a.finish();b.finish()

if __name__=='__main__':
 if "--recovery" in sys.argv:
  recovery()
  if os.getenv('PT_OLD_AUDIT_EXE'):
   previous=Path(os.environ['PT_OLD_AUDIT_EXE']).resolve(strict=True)
   recovery(previous)
   incompatible(previous)
  controls()
 else:
  keyboard()
  pair()
 if "--matrix" in sys.argv:matrix()
