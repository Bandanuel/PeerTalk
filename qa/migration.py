"""Opt-in upgrade from the v0.2.0 audit binary to a v0.3 audit binary."""
from gui import UI,EXE,Path
import os
old=Path(os.environ['PT_020_EXE']).resolve(strict=True)
a=UI(old,'legacy-a')
b=UI(old,'legacy-b')
try:
 ma=a('state')['mine'];mb=b('state')['mine']
 a('act','copy');b('act','add');b('key','v','ctrl');b('act','request')
 a.wait(lambda v:v['peers']==1);a('select');a('act','accept')
 for p in (a,b):p('select');p.wait(lambda v:v['online'])
 a('click',470,610);a('type','Привет из 0.2.0');a('key','enter')
 b.wait(lambda v:v['messages']==1)
 a.finish();a=UI(EXE,'migrated-a',reopen=a.dir);a('select')
 a.wait(lambda v:v['online'] and v['messages']==1 and v['mine']==ma)
 assert a("state")["mesh"]==0
 a('click',470,610);a('type','Совместимость');a('key','enter');b.wait(lambda v:v['messages']==2)
 print("PASS 0.2.0 profile and private text with mixed versions")
 b.finish();b=UI(EXE,'migrated-b',reopen=b.dir);b('select')
 b.wait(lambda v:v['mesh']==1 and v['messages']==2 and v['mine']==mb)
 for level in (1,2,0):
  a('act','profile');a('presence',level);a('act','save')
  if level==1:b.wait(lambda v:v['status_text']=='Не беспокоить')
  if level==2:b.wait(lambda v:not v['online'])
  if level==0:b.wait(lambda v:v['online'] and v['mesh']==1,timeout=55)
 print('PASS DND, offline, online and restored paths')
 a('act','new-room');a('room-name','Группа');a('pick-first');a('act','group-apply')
 b.wait(lambda v:v['rooms']==1);b('select-room');b('act','join')
 a.wait(lambda v:v['members']==2);a('select-room')
 b.finish();a.wait(lambda v:not v['online'])
 a('click',470,615);a('type','Офлайн в группе');a('key','enter')
 assert a('state')['messages']==1
 a.finish()
 a=UI(EXE,'again-a',reopen=a.dir);b=UI(EXE,'again-b',reopen=b.dir)
 for p in (a,b):p('select-room')
 b.wait(lambda v:v['messages']==1 and v['last'][0]=='Офлайн в группе',timeout=60)
 print("PASS encrypted group state, pending text after both processes restart")
finally:a.finish();b.finish()