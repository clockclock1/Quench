#!/usr/bin/env python3
from pathlib import Path
import runpy,threading,concurrent.futures,tempfile,types,json
g=runpy.run_path(str(Path(__file__).with_name('vm_bench_budget_observer.py')))
L=g['BudgetLedger']
# Reserve atomically; repeated settlement and transport/incomplete/invalid usage.
b=L(20,8,20)
with concurrent.futures.ThreadPoolExecutor(max_workers=8) as p:out=list(p.map(lambda _:b.reserve(),range(8)))
assert sum(x[0] is not None for x in out)==1 and b.attempts==1 and b.remaining==12
res=next(x[0] for x in out if x[0]);s=b.settle(res['request_index'],{'status':502,'done':False,'usage':{'completion_tokens':1},'usage_final':True})
assert s['budget_charged']==8 and s['budget_after']==12 and s['budget_charge_basis']=='transport_or_incomplete_reserved'
try:b.settle(1,{})
except RuntimeError:pass
else:raise AssertionError('duplicate settlement allowed')
r,_=b.reserve();s=b.settle(r['request_index'],{'status':200,'done':True,'usage_final':True,'usage':{'completion_tokens':-1}})
assert s['budget_charged']==8 and s['budget_after']==4
r,_=b.reserve();assert r['budget_reserved']==4;s=b.settle(r['request_index'],{'status':200,'done':True,'usage_final':True,'usage':{'completion_tokens':5}})
assert s['budget_indeterminate'] and s['budget_charge_basis']=='provider_over_cap' and b.reserve()[1]=='provider_cap_violation'
# True empty zero is valid; zero with generated fragments and interim-only usage are not.
for meta,expected,basis in [
 ({'usage_final':True,'usage':{'prompt_tokens':1000,'completion_tokens':0}},0,'reported_completion_tokens'),
 ({'usage_final':True,'usage':{'completion_tokens':0},'response_has_reasoning':True},8,'zero_usage_with_generated_output_reserved'),
 ({'usage_final':True,'usage':{'completion_tokens':0},'response_has_tools':True},8,'zero_usage_with_generated_output_reserved'),
 ({'usage':{'completion_tokens':1},'interim_usage_seen':True},8,'missing_or_invalid_usage_reserved'),
 ({'usage_final':True,'usage_final_invalid':True,'usage':{'completion_tokens':1}},8,'missing_or_invalid_usage_reserved'),
 ({'usage_final':True,'usage':{'output_tokens':3}},3,'reported_completion_tokens')]:
 b=L(25,8,2);r,_=b.reserve();s=b.settle(r['request_index'],{'status':200,'done':True,**meta});assert s['budget_charged']==expected and s['budget_charge_basis']==basis
# Final usage handling; interim data never charged; duplicate final not double-counted.
final_usage=g['final_usage'];meta={}
u=final_usage(meta,{'usage':{'completion_tokens':2}},{},False);assert u=={} and meta['interim_usage_seen'] and not meta.get('usage_final')
u=final_usage(meta,{'usage':{'completion_tokens':4,'completion_tokens_details':{'reasoning_tokens':3}}},u,True);assert u['completion_tokens']==4 and u['reasoning_tokens']==3 and meta['usage_final']
u=final_usage(meta,{'usage':{'completion_tokens':4}},u,True);assert u['completion_tokens']==4 and not meta.get('usage_final_invalid')
u=final_usage(meta,{'usage':{'completion_tokens':1}},u,True);assert meta['usage_final_invalid'] and meta['reported_completion_max']==4
meta={};u=final_usage(meta,{'usage':{'completion_tokens':False}},{},True);assert meta['usage_final_invalid'] and not u
# Actual trusted broker request framing. Fake callback inspects durable reservation
# before generation; cap lower than native is only cumulative boundary, never raised.
broker=g['host_broker'];env=broker.__globals__
def exercise(total,arm,limit,script,requests,expected_caps,expected_charges,expected_denials):
 with tempfile.TemporaryDirectory() as d:
  log=Path(d)/'metrics.jsonl';a=types.SimpleNamespace(max_total_output_tokens=total,max_output_tokens=arm,max_requests=limit,model='deepseek-flash',fake=True,run_id='offline-ledger-test',log=log,max_response_bytes=16<<20,upstream_timeout=1)
  fake_calls=[]
  def synth(s,model,stream):
   latest=json.loads(log.read_text().splitlines()[-1]);assert latest['event']=='budget_reserved' and latest['client_requested_max_tokens']==arm
   assert latest['parameters']['reasoning_effort']=='low'
   fake_calls.append(latest['parameters']['max_tokens'])
   g['send_json'](s,{'status':200,'content_type':'application/json'});g['send_frame'](s,b'{}');g['send_frame'](s,b'')
   return script[len(fake_calls)-1]
  env['fake_response']=synth
  parent,child=g['tcp_pair']();th=threading.Thread(target=broker,args=(parent,a,None),daemon=True);th.start()
  statuses=[]
  for body in requests:
   g['send_json'](child,{'path':'/v1/chat/completions','body':body})
   h=json.loads(g['read_frame'](child,65536));statuses.append(h['status'])
   while g['read_frame'](child):pass
  child.close();th.join(3);parent.close();assert not th.is_alive()
  rows=[json.loads(x) for x in log.read_text().splitlines()]
  reserves=[x for x in rows if x.get('event')=='budget_reserved'];settled=[x for x in rows if 'request_index' in x];denied=[x for x in rows if x.get('event')=='budget_denied']
  assert fake_calls==expected_caps and [x['budget_reserved'] for x in reserves]==expected_caps and [x['budget_charged'] for x in settled]==expected_charges and [x['reason'] for x in denied]==expected_denials
  assert len(reserves)==len(settled)==len(expected_caps)
  assert all(x['budget_after']>=0 and x['budget_cumulative_charged']<=total for x in settled)
  print('actual broker fake wire caps',fake_calls,'charges',expected_charges,'denials',expected_denials,'status',statuses)
body={'model':'deepseek-flash','stream':False,'messages':[{'role':'user','content':'synthetic'}],'reasoning_effort':'low','max_tokens':8}
bad=body|{'max_completion_tokens':8};mismatch=body|{'max_tokens':1}
exercise(20,8,20,[{'completion_tokens':3},{},{'completion_tokens':5},{'completion_tokens':4}],[bad,mismatch]+[body]*5,[8,8,8,4],[3,8,5,4],['invalid_client_cap','native_arm_cap_mismatch','cumulative_output_budget'])
exercise(100,8,2,[{'completion_tokens':0},{'output_tokens':1}],[body]*3,[8,8],[0,1],['forwarded_attempt_budget'])
exercise(100,8,20,[{'completion_tokens':9}],[body]*2,[8],[8],['provider_cap_violation'])
print('PASS all offline budget/usage/final/duplicate/concurrency/actual fake wire tests')

# Exercise actual forward SSE parsing without network: fake HTTPConnection and
# socket frame consumer, including interim vs final usage and incomplete stream.
import io
F=g['forward'];fg=F.__globals__;actual_conn=fg['http.client'].HTTPConnection if 'http.client' in fg else fg['http'].client.HTTPConnection
def sse(obj):return ('data: '+json.dumps(obj)+'\n\n').encode()
def forwarding(chunks):
 class Resp(io.BytesIO):
  status=200
  def getheader(self,name,default):return 'text/event-stream'
 class Conn:
  def __init__(self,*a,**kw):pass
  def request(self,method,path,data,headers):
   body=json.loads(data);assert method=='POST' and body['max_tokens']==8 and body['reasoning_effort']=='low'
  def getresponse(self):return Resp(b''.join(chunks))
  def close(self):pass
 fg['http'].client.HTTPConnection=Conn
 a,b=g['tcp_pair']();meta={'finish_reasons':[],'response_has_text':False,'response_has_tools':False,'response_has_reasoning':False}
 try:F(a,{'model':'deepseek-flash','stream':True,'max_tokens':8,'reasoning_effort':'low'},'offline-dummy','deepseek-flash',meta,1<<20,1)
 finally:a.close();b.close();fg['http'].client.HTTPConnection=actual_conn
 return meta
text=sse({'choices':[{'delta':{'content':'synthetic'},'finish_reason':None}],'usage':{'completion_tokens':1}})
finish=sse({'choices':[{'delta':{},'finish_reason':'stop'}]})
usage=sse({'choices':[],'usage':{'completion_tokens':3}})
done=b'data: [DONE]\n\n'
m=forwarding([text,finish,usage,usage,done]);assert m['usage_final'] and m['interim_usage_seen'] and m['usage']['completion_tokens']==3 and m['done'] and not m.get('usage_final_invalid')
l=L(20,8,20);r,_=l.reserve();assert l.settle(r['request_index'],m)['budget_charged']==3
m=forwarding([text,finish,done]);assert m['done'] and m['usage']=={} and not m.get('usage_final')
l=L(20,8,20);r,_=l.reserve();assert l.settle(r['request_index'],m)['budget_charged']==8
m=forwarding([text,finish,sse({'choices':[],'usage':{'completion_tokens':0}}),done]);assert m['response_has_text'] and m['usage']['completion_tokens']==0
l=L(20,8,20);r,_=l.reserve();assert l.settle(r['request_index'],m)['budget_charge_basis']=='zero_usage_with_generated_output_reserved'
m=forwarding([text,finish,usage]);assert not m['done'] and m['error']=='sse_missing_done'
l=L(20,8,20);r,_=l.reserve();assert l.settle(r['request_index'],m)['budget_charged']==8
print('PASS actual forward SSE final usage, duplicate, interim-only, zero inconsistency, missing DONE')
