"""Device-free, repeated screen-share stress on the QA application's own window."""
from gui import UI,EXE
from measure import sample
import time
a,b=UI(EXE,'cycle1'),UI(EXE,'cycle2')
try:
 a('synthetic','А');b('synthetic','Б')
 a('act','invite');x=a('clip')['text'];b('act','invite');y=b('clip')['text']
 a('route',y);b('route',x)
 for p in (a,b):p.wait(lambda v:v['mesh']==1);p('select')
 sample(a,'start')
 for i in range(8):
  if i:time.sleep(2.2)
  a('act','call')
  b.wait(lambda v:v['stage']==2 and v['cards']==2)
  b('act','answer');a.wait(lambda v:v['stage']==3 and v['cards']==2)
  a('restore');a('talk','screen');a('talk','preview-own')
  a.wait(lambda v:v.get('surface',0)>0,timeout=12)
  a('talk','broadcast')
  b.wait(lambda v:v.get('surface',0)>0,timeout=14)
  if not i:b('talk-snap','shown')
  a('talk','stop');a('act','end')
  b.wait(lambda v:v['stage']==0 and v['cards']==0)
  a.wait(lambda v:v['stage']==0 and v['cards']==0)
  if i in [0,3,7]:sample(a,'after-'+str(i+1))
  print('PASS cycle',i+1)
finally:a.finish();b.finish()