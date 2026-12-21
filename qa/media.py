"""Run on ui-audit only. No microphone or desktop capture. WGC target belongs to the QA process."""
from gui import UI,EXE,ROOT
import time,sys
a=UI(EXE,'matcha')
b=UI(EXE,'berry')
def stats(p):
 v=p('state');return {k:v.get(k) for k in ('status','stage','rooms','members','cards','surface','system','received','gain','note','problem','talkmsg')}
try:
 a('synthetic','Матча');b('synthetic','Земляника')
 a('act','voice');a.snap('voice');a('act','shortcuts');a.snap('keys');a('act','save-keys')
 a('act','copy');b('act','add');b('key','v','ctrl');b('act','request')
 a.wait(lambda v:v['peers']==1);a('select');a('act','accept')
 for p in [a,b]:
  p('select');p.wait(lambda v:v['online'] and v['status']==2)
 a('act','new-room');a('room-name','Вечерний чай');a('pick-first');a.snap('newroom');a('act','group-apply')
 b.wait(lambda v:v['rooms']==1);b('select-room');b.snap('invited');b('act','join')
 a.wait(lambda v:v['members']==2);a('select-room');a('click',490,615);a('type','Привет группе');a('key','enter')
 b.wait(lambda v:v['messages']==1);b.snap('room')
 a('act','pin');a('act','quiet');a('act','key');a.snap('members');a('key','esc')
 print("PASS group invite, accept, text, pin and notification control")
 a('act','call');b.wait(lambda v:v['stage']==2 and v['cards']==2)
 b('talk-snap','incoming');b('talk','answer')
 for p in [a,b]:
  p.wait(lambda v:v['stage']==3 and v['received']>600)
 a('talk-snap','call')
 a('talk','volume',164);a.wait(lambda v:v['gain']==164)
 a('talk','volume',0);a.wait(lambda v:v['gain']==0)
 a('talk','volume',100);a('talk','mic');time.sleep(.5)
 x=b('state')['received'];time.sleep(.45);assert b('state')['received']==x
 a('talk','mic');b.wait(lambda v:v['received']>x+300)
 a('talk','deaf');a('talk','deaf')
 a('talk-size',395,345);a('talk-snap','small',delay=.4);a('talk-size',796,548)
 print("PASS call, synthetic simultaneous audio, volume, mute, resume")
 if '--screen' in sys.argv:
  a('restore');a('talk','screen');a('talk','preview-own')
  a.wait(lambda v:v.get('surface',0)>0,timeout=12)
  assert not b('state').get('surface',0)
  a('talk','broadcast')
  b.wait(lambda v:v.get('surface',0)>0 and v['system']>200,timeout=16)
  b('talk-snap','presentation');b('talk','full');b('talk','full')
  a('talk','stop');b.wait(lambda v:v.get('surface',0)==0)
  print('PASS WGC of test app only, preview, QUIC, synthetic system audio, fullscreen and stop')
 a('talk','end')
 b.wait(lambda v:v['stage']==0)
 a('act','leave');a('act','confirm')
 b.wait(lambda v:v['members']==1)
 print('PASS hangup and leave group')
except Exception:
 for p in [a,b]:
  if p.proc.poll()==None:print(stats(p));p.snap('fail')
 raise
finally:a.finish();b.finish()