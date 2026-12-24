#!/usr/bin/env python3
"""Linux guest benchmark runner; fixed endpoint, live SSE, isolated candidates.
No cloud/desktop mediation. The trusted parent owns the only upstream connection/key.
The fresh user+network namespace has only loopback; its trusted relay accesses a
preconnected TCP stream inherited across unshare, not a host interface or API key.
"""
import argparse, fcntl, http.client, http.server, json, os, pathlib, signal, socket, struct, subprocess, sys, threading, time, uuid
PORT=17890
BASE=f"http://127.0.0.1:{PORT}/v1"
HOST="REDACTED_ENDPOINT"
UPSTREAM_PORT=0
PATH="/v1/chat/completions"
MAX_BODY=8<<20
MAX_RESPONSE=16<<20
DUMMY="benchmark-local-gateway"
THIS=pathlib.Path(__file__).resolve()
def recv_exact(s,n):
    out=bytearray()
    while len(out)<n:
        b=s.recv(n-len(out))
        if not b:
            if not out:return None
            raise EOFError("partial frame")
        out.extend(b)
    return bytes(out)
def read_frame(s,maxlen=MAX_RESPONSE):
    h=recv_exact(s,4)
    if h is None:return None
    n=struct.unpack("!I",h)[0]
    if n>maxlen:raise ValueError("frame too large")
    return recv_exact(s,n) if n else b""
def send_frame(s,b):
    s.sendall(struct.pack("!I",len(b))+b)
def send_json(s,x):
    send_frame(s,json.dumps(x,separators=(",",":")).encode())
def tcp_pair():
    # AF_UNIX not required, no persistent/public listener.
    with socket.socket() as listener:
        listener.bind(("127.0.0.1",0));listener.listen(1)
        child=socket.socket();child.connect(listener.getsockname())
        parent,_=listener.accept()
    return parent,child
def safe_log(filepath,obj):
    with open(filepath,"a",encoding="utf8") as f:
        f.write(json.dumps(obj,separators=(",",":"))+"\n");f.flush()
        if obj.get("event")=="budget_reserved":os.fsync(f.fileno())
def emit_local_error(s,status,category):
    send_json(s,{"status":status,"content_type":"application/json"})
    send_frame(s,json.dumps({"error":category}).encode());send_frame(s,b"")
def fake_response(s,model,stream):
    usage={"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}
    base={"id":"bench-fake","object":"chat.completion.chunk","created":int(time.time()),"model":model}
    send_json(s,{"status":200,"content_type":"text/event-stream" if stream else "application/json"})
    if stream:
        for choices,u in [([{"index":0,"delta":{"role":"assistant","content":"BENCH_FAKE_OK"},"finish_reason":None}],None),([{"index":0,"delta":{},"finish_reason":"stop"}],None),([],usage)]:
            d=dict(base,choices=choices)
            if u:d["usage"]=u
            send_frame(s,("data: "+json.dumps(d)+"\n\n").encode())
        send_frame(s,b"data: [DONE]\n\n")
    else:
        send_frame(s,json.dumps(dict(base,object="chat.completion",choices=[{"index":0,"message":{"role":"assistant","content":"BENCH_FAKE_OK"},"finish_reason":"stop"}],usage=usage)).encode())
    send_frame(s,b"")
    return usage
def usage_only(x):
    if not isinstance(x,dict):return {}
    # Keep only numeric usage fields, never provider-controlled string data.
    allowed=("prompt_tokens","completion_tokens","total_tokens","input_tokens","output_tokens","reasoning_tokens","cached_tokens")
    result={k:v for k,v in x.items() if k in allowed and type(v) is int and v>=0}
    for detail in ("completion_tokens_details","output_tokens_details"):
        d=x.get(detail)
        if isinstance(d,dict) and type(d.get("reasoning_tokens")) is int and d["reasoning_tokens"]>=0:
            result["reasoning_tokens"]=d["reasoning_tokens"]
    cap=result.get("completion_tokens",result.get("output_tokens"))
    if cap is not None and result.get("reasoning_tokens",0)>cap:result.pop("reasoning_tokens",None)
    return result
def response_metrics(meta,obj):
    # Record booleans and validated finish reason enums only, never model content.
    if not isinstance(obj,dict):return
    choices=obj.get("choices")
    for choice in choices if isinstance(choices,list) else []:
        if not isinstance(choice,dict):continue
        f=choice.get("finish_reason")
        if f in ("stop","length","tool_calls","function_call","content_filter","error"):
            if f not in meta.setdefault("finish_reasons",[]):meta["finish_reasons"].append(f)
        value=choice.get("delta") or choice.get("message") or {}
        if isinstance(value,dict):
            for metric,fields in (("response_has_text",("content",)),("response_has_tools",("tool_calls","function_call")),("response_has_reasoning",("reasoning_content","reasoning"))):
                if any(value.get(k) for k in fields):meta[metric]=True
def final_usage(meta,obj,previous,eligible):
    raw=obj.get("usage") if isinstance(obj,dict) else None
    if not isinstance(raw,dict) or not raw:return previous
    if not eligible:
        meta["interim_usage_seen"]=True;return previous
    meta["usage_final"]=True
    values=[raw[k] for k in ("completion_tokens","output_tokens") if k in raw]
    valid=[v for v in values if type(v) is int and v>=0]
    if valid:meta["reported_completion_max"]=max([meta.get("reported_completion_max",0),*valid])
    if not values or len(valid)!=len(values) or len(set(valid))!=1:meta["usage_final_invalid"]=True
    old=[previous[k] for k in ("completion_tokens","output_tokens") if k in previous]
    if old and valid and set(old)!=set(valid):meta["usage_final_invalid"]=True
    return usage_only(raw)
def forward(s,body,key,model,meta,max_response,upstream_timeout):
    conn=http.client.HTTPConnection(HOST,UPSTREAM_PORT,timeout=upstream_timeout)
    started=time.monotonic();n=0;usage={};done=False;headed=False
    # Direct fixed host/port/path. No system/environment proxy, no redirects.
    try:
        conn.request("POST",PATH,json.dumps(body,separators=(",",":")).encode(),
            {"Authorization":"Bearer "+key,"Content-Type":"application/json","Accept":"text/event-stream" if body.get("stream") else "application/json","Connection":"close"})
        r=conn.getresponse();meta["status"]=r.status;meta["headers_ms"]=round((time.monotonic()-started)*1000)
        mime=r.getheader("Content-Type","application/json").split(";",1)[0].strip().lower()
        if not 200<=r.status<300:
            # Error bodies can include sensitive provider diagnostics. Keep status only.
            emit_local_error(s,r.status,"upstream HTTP error");return
        if mime not in ("text/event-stream","application/json"):
            meta["error"]="unexpected_content_type";emit_local_error(s,502,"unexpected upstream content type");return
        send_json(s,{"status":r.status,"content_type":mime});headed=True
        if mime=="text/event-stream":
            # Read complete SSE lines and forward each immediately. Finish at [DONE], even
            # if upstream leaves connection open. Never buffer the whole streaming response.
            while True:
                line=r.readline(1<<20)
                if not line:break
                n+=len(line)
                if n>max_response or (len(line)==1<<20 and not line.endswith(b"\n")):
                    meta["error"]="response_cap";break
                if not meta.get("first_byte_ms"):meta["first_byte_ms"]=round((time.monotonic()-started)*1000)
                if line.startswith(b"data:"):
                    payload=line[5:].strip()
                    if payload==b"[DONE]":
                        send_frame(s,b"data: [DONE]\n\n");done=True;break
                    try:
                        obj=json.loads(payload);response_metrics(meta,obj)
                        if obj.get("model") is not None:meta["returned_model"]=model if obj.get("model")==model else "different"
                        usage=final_usage(meta,obj,usage,bool(meta.get("finish_reasons")))
                    except (ValueError,AttributeError):pass
                if key.encode() in line:line=line.replace(key.encode(),b"[redacted]")
                send_frame(s,line)
            if not done and "error" not in meta:meta["error"]="sse_missing_done"
        else:
            raw=r.read(max_response+1);n=len(raw)
            if n>max_response:meta["error"]="response_cap"
            else:
                try:obj=json.loads(raw);response_metrics(meta,obj);usage=final_usage(meta,obj,usage,True)
                except (ValueError,AttributeError):pass
                send_frame(s,raw.replace(key.encode(),b"[redacted]"));done=True
        send_frame(s,b"")
    except (OSError,http.client.HTTPException,ValueError,TimeoutError) as e:
        meta["error"]="upstream_"+type(e).__name__
        try:
            if headed:send_frame(s,b"")
            else:emit_local_error(s,502,"upstream transport failure")
        except (OSError,EOFError):pass
    finally:
        conn.close();meta.update(upstream_ms=round((time.monotonic()-started)*1000),response_bytes=n,usage=usage,done=done)
class BudgetLedger:
    # The namespace link lock serializes requests; this lock also makes reservation
    # itself atomic and refuses any overlapping pending reservation.
    def __init__(self,total,arm_cap,max_attempts):
        if type(total) is not int or total<=0 or type(arm_cap) is not int or arm_cap<=0 or type(max_attempts) is not int or max_attempts<=0:raise ValueError("invalid budget")
        self.total=total;self.arm_cap=arm_cap;self.max_attempts=max_attempts;self.remaining=total;self.attempts=0;self.pending=None;self.indeterminate=False;self.lock=threading.Lock()
    def reserve(self):
        with self.lock:
            if self.indeterminate:return None,"provider_cap_violation"
            if self.pending is not None:return None,"reservation_pending"
            if self.attempts>=self.max_attempts:return None,"forwarded_attempt_budget"
            if self.remaining<=0:return None,"cumulative_output_budget"
            before=self.remaining;cap=min(self.arm_cap,before)
            self.attempts+=1;self.remaining-=cap
            self.pending=(self.attempts,cap)
            return {"request_index":self.attempts,"budget_total":self.total,"budget_arm_cap":self.arm_cap,"budget_before":before,"budget_reserved":cap,"budget_after_reserve":self.remaining},None
    def settle(self,index,meta):
        with self.lock:
            if self.pending is None or self.pending[0]!=index:raise RuntimeError("missing or duplicate reservation")
            cap=self.pending[1];u=meta.get("usage")
            vals=[u[k] for k in ("completion_tokens","output_tokens") if k in u] if isinstance(u,dict) else []
            valid=[v for v in vals if type(v) is int and v>=0]
            # Reported over-cap consumption is indeterminate. Continue no further forwarding.
            if any(v>cap for v in valid) or meta.get("reported_completion_max",0)>cap:
                charge=cap;basis="provider_over_cap";self.indeterminate=True
            elif meta.get("status")!=200 or meta.get("done") is not True or meta.get("error"):
                charge=cap;basis="transport_or_incomplete_reserved"
            elif meta.get("usage_final") is True and not meta.get("usage_final_invalid") and vals and len(valid)==len(vals) and len(set(valid))==1:
                generated=any(meta.get(k) for k in ("response_has_text","response_has_tools","response_has_reasoning"))
                if valid[0]==0 and generated:charge=cap;basis="zero_usage_with_generated_output_reserved"
                else:charge=valid[0];basis="reported_completion_tokens"
            else:
                charge=cap;basis="missing_or_invalid_usage_reserved"
            self.remaining+=cap-charge;self.pending=None
            return {"budget_charged":charge,"budget_after":self.remaining,"budget_cumulative_charged":self.total-self.remaining,"budget_charge_basis":basis,"budget_indeterminate":self.indeterminate}
def host_broker(s,a,key,observer=None):
    ledger=BudgetLedger(a.max_total_output_tokens,a.max_output_tokens,a.max_requests)
    while True:
        try:
            frame=read_frame(s,MAX_BODY+65536)
            if frame is None:return
            start=time.monotonic();req=json.loads(frame);body=req.get("body");route=req.get("path")
            # Candidate only sees local gateway, but validate at both ends.
            if route!=PATH or not isinstance(body,dict) or body.get("model")!=a.model:
                emit_local_error(s,403,"route/model refused");continue
            # Native eval arm explicitly sends max_tokens equal to arm cap.
            # The trusted gateway ONLY reduces it to cumulative remaining budget.
            # Never silently raise a smaller native cap or accept incompatible fields.
            client_cap=body.get("max_tokens")
            if type(client_cap) is not int or client_cap<=0 or "max_completion_tokens" in body:
                safe_log(a.log,{"run_id":a.run_id,"event":"budget_denied","reason":"invalid_client_cap","status":400,"forwarded_attempts":ledger.attempts,"budget_after":ledger.remaining,"budget_indeterminate":ledger.indeterminate})
                emit_local_error(s,400,"invalid output token limit");continue
            if client_cap!=a.max_output_tokens:
                safe_log(a.log,{"run_id":a.run_id,"event":"budget_denied","reason":"native_arm_cap_mismatch","status":400,"forwarded_attempts":ledger.attempts,"client_requested_max_tokens":client_cap,"budget_arm_cap":a.max_output_tokens,"budget_after":ledger.remaining,"budget_indeterminate":ledger.indeterminate})
                emit_local_error(s,400,"native output arm cap mismatch");continue
            res,denial=ledger.reserve()
            if res is None:
                safe_log(a.log,{"run_id":a.run_id,"event":"budget_denied","reason":denial,"status":429,"forwarded_attempts":ledger.attempts,"budget_after":ledger.remaining,"budget_indeterminate":ledger.indeterminate})
                emit_local_error(s,429,"benchmark output or request budget exhausted");continue
            body["max_tokens"]=res["budget_reserved"]
            meta={"run_id":a.run_id,"request_id":uuid.uuid4().hex,**res,
                  "model":a.model,"request_bytes":len(frame),"stream":bool(body.get("stream")),"fake":a.fake,"client_requested_max_tokens":client_cap}
            ts=body.get("tools")
            ts=ts if isinstance(ts,list) else []
            ms=body.get("messages")
            ms=ms if isinstance(ms,list) else []
            acp_names=("compress","decompress","search_context","acp_status","acp_retrieve")
            def sysbytes(m):
                if not isinstance(m,dict) or m.get("role")!="system":return 0
                v=m.get("content")
                return len(v.encode("utf-8",errors="replace")) if isinstance(v,str) else len(json.dumps(v,ensure_ascii=False,separators=(",",":")).encode("utf-8",errors="replace"))
            meta.update(system_bytes=sum(map(sysbytes,ms)),tool_schema_bytes=len(json.dumps(ts,ensure_ascii=False,separators=(",",":")).encode("utf-8",errors="replace")),tool_count=len(ts),acp_tools_count=sum(isinstance(t,dict) and isinstance(t.get("function"),dict) and t["function"].get("name") in acp_names for t in ts),finish_reasons=[],response_has_text=False,response_has_tools=False,response_has_reasoning=False)
            marker="[Evaluation action check]"
            def marker_count(m):
                if not isinstance(m,dict):return 0
                v=m.get("content")
                if isinstance(v,str):return v.count(marker)
                if isinstance(v,list):return sum(x.get("text","").count(marker) for x in v if isinstance(x,dict) and isinstance(x.get("text"),str))
                return 0
            seen_ids=set();readonly=mutation=shell=0
            for msg in ms:
                if not isinstance(msg,dict) or msg.get("role")!="assistant":continue
                tc=msg.get("tool_calls")
                if not isinstance(tc,list):continue
                for item in tc:
                    if not isinstance(item,dict):continue
                    ident=item.get("id")
                    if isinstance(ident,str) and ident:
                        if ident in seen_ids:continue
                        seen_ids.add(ident)
                    fn=item.get("function")
                    name=fn.get("name") if isinstance(fn,dict) else None
                    if name in ("read_file","grep_search","glob"):readonly+=1
                    elif name in ("edit_file","write_file"):mutation+=1
                    elif name=="run_command":shell+=1
            marker_total=sum(map(marker_count,ms))
            meta.update(action_hint_present=marker_total>0,action_hint_count=marker_total,prior_known_readonly_calls=readonly,prior_explicit_mutation_calls=mutation,prior_shell_calls=shell)
            meta["parameters"]={k:body[k] for k in ("max_tokens","max_completion_tokens","temperature","top_p") if type(body.get(k)) in (int,float)}
            if body.get("reasoning_effort") in ("none","minimal","low","medium","high","xhigh"):
                meta["parameters"]["reasoning_effort"]=body["reasoning_effort"]
            meta["parameters"]["include_usage"]=bool((body.get("stream_options") or {}).get("include_usage")) if isinstance(body.get("stream_options"),dict) else False
            # Durable metadata-only reservation precedes any upstream connection.
            # Missing settlement after deadline/cancel means full reserved amount is charged
            # conservatively by result analysis; it is never treated as zero usage.
            reservation={"run_id":a.run_id,"event":"budget_reserved","attempt_index":res["request_index"],"budget_total":res["budget_total"],"budget_arm_cap":res["budget_arm_cap"],"budget_before":res["budget_before"],"budget_reserved":res["budget_reserved"],"budget_after_reserve":res["budget_after_reserve"],"parameters":meta["parameters"],"fake":a.fake,"client_requested_max_tokens":client_cap}
            if observer is not None:
                try:
                    observed=observer.observe(res["request_index"])
                    if observed is None:observed=observer.report()
                except Exception:observed={"status":"unknown","reason":"observer_exception"}
                safe_log(a.log,{"run_id":a.run_id,"event":"source_delta_boundary","attempt_index":res["request_index"],"source_delta":observed})
            safe_log(a.log,reservation)
            try:
                if a.fake:
                    meta.update(status=200,usage=fake_response(s,a.model,bool(body.get("stream"))),done=True,usage_final=True,upstream_ms=0)
                else:forward(s,body,key,a.model,meta,a.max_response_bytes,a.upstream_timeout)
            finally:
                meta.update(ledger.settle(res["request_index"],meta))
                meta["gateway_ms"]=round((time.monotonic()-start)*1000);safe_log(a.log,meta)
        except (OSError,EOFError,ValueError,TypeError,AttributeError):return
class NamespaceGateway(http.server.BaseHTTPRequestHandler):
    protocol_version="HTTP/1.0"
    def log_message(self,*args):pass
    def reply(self,status,body):
        raw=json.dumps(body).encode();self.send_response(status);self.send_header("Content-Type","application/json");self.send_header("Content-Length",str(len(raw)));self.end_headers();self.wfile.write(raw)
    def do_GET(self):
        if self.path!="/v1/models":return self.reply(404,{"error":"route refused"})
        return self.reply(200,{"object":"list","data":[{"id":self.server.model,"object":"model"}]})
    def do_POST(self):
        if self.path!=PATH:return self.reply(404,{"error":"route refused"})
        try:
            n=int(self.headers.get("Content-Length","0"))
            if not 0<n<=MAX_BODY:raise ValueError("invalid length")
            body=json.loads(self.rfile.read(n))
            if not isinstance(body,dict):raise ValueError("not object")
        except (ValueError,TypeError):return self.reply(400,{"error":"invalid request"})
        if body.get("model")!=self.server.model:return self.reply(403,{"error":"model refused"})
        with self.server.link_lock:
            try:
                send_json(self.server.link,{"path":self.path,"body":body})
                header=read_frame(self.server.link,65536)
                if not header:return self.reply(502,{"error":"gateway disconnected"})
                meta=json.loads(header)
                self.send_response(int(meta["status"]));self.send_header("Content-Type",meta["content_type"]);self.end_headers()
                broken=False
                while True:
                    chunk=read_frame(self.server.link,self.server.max_response)
                    if chunk is None or not chunk:break
                    if not broken:
                        try:self.wfile.write(chunk);self.wfile.flush()
                        except (BrokenPipeError,ConnectionResetError):broken=True
            except (OSError,EOFError,ValueError,KeyError):return
class GatewayServer(http.server.ThreadingHTTPServer):
    daemon_threads=True
def setup_lo():
    with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as s:
        f=struct.unpack("16sH14x",fcntl.ioctl(s,0x8913,struct.pack("16sH14x",b"lo",0)))[1]
        fcntl.ioctl(s,0x8914,struct.pack("16sH14x",b"lo",f|1))
def inside(model,command):
    home=pathlib.Path("/home/agent/.pi/agent");home.mkdir(parents=True,exist_ok=True)
    cfg={"providers":{"bench":{"baseUrl":BASE,"api":"openai-completions","apiKey":DUMMY,"compat":{"supportsDeveloperRole":False,"supportsReasoningEffort":False},"models":[{"id":model,"reasoning":False,"contextWindow":64000,"maxTokens":8192,"input":["text"]}]}}}
    (home/"models.json").write_text(json.dumps(cfg))
    env=os.environ.copy();env.update(HOME="/home/agent",PI_CODING_AGENT_DIR=str(home),QUENCH_API_BASE=BASE,QUENCH_MODEL=model,QUENCH_API_KEY=DUMMY)
    raise SystemExit(subprocess.run(command,env=env,stdin=subprocess.DEVNULL).returncode)
def net_namespace(config):
    setup_lo()
    c=config
    # Fresh mount/PID namespace. Only project and trusted dependency allowlist.
    b=["/usr/bin/bwrap","--unshare-pid","--unshare-ipc","--unshare-uts","--die-with-parent","--new-session","--cap-drop","ALL","--clearenv",
       "--ro-bind","/usr","/usr","--proc","/proc","--dev","/dev","--tmpfs","/tmp","--tmpfs","/run","--dir","/home","--dir","/home/agent",
       "--ro-bind" if c["candidate_ro"] else "--bind",c["candidate"],"/work","--ro-bind",str(THIS),"/vm_bench.py",
       "--setenv","PATH","/opt/bin:/usr/bin:/bin","--setenv","HOME","/home/agent","--setenv","TERM","dumb","--chdir","/work"]
    for loc in ("/bin","/sbin","/lib","/lib64"):
        if os.path.exists(loc):
            if os.path.islink(loc):b+=["--symlink",os.readlink(loc),loc]
            else:b+=["--ro-bind",loc,loc]
    if os.path.isdir("/etc/ssl/certs"):b+=["--ro-bind","/etc/ssl/certs","/etc/ssl/certs"]
    if c["node"]:b+=["--ro-bind",c["node"],"/opt/bin/node"]
    if c["pi_root"]:b+=["--ro-bind",c["pi_root"],"/pi/node_modules"]
    for src,dst in c["ro"]:b+=["--ro-bind",src,dst]
    for k,v in c["env"]:b+=["--setenv",k,v]
    b+=["--","/usr/bin/python3","/vm_bench.py","--inside",c["model"],*c["command"]]
    if c["no_api"]:os.execv(b[0],b)
    # Parent's connected socket crosses namespace via inherited FD, but child
    # bwrap closes all such FDs. Namespace has NO other network interface/route.
    link=socket.socket(fileno=c["fd"]);link.set_inheritable(False)
    with GatewayServer(("127.0.0.1",PORT),NamespaceGateway) as gateway:
        gateway.model=c["model"];gateway.link=link;gateway.link_lock=threading.Lock();gateway.max_response=c["max_response_bytes"]
        threading.Thread(target=gateway.serve_forever,daemon=True).start()
        raise SystemExit(subprocess.run(b,stdin=subprocess.DEVNULL,close_fds=True).returncode)
def main():
    os.umask(0o077)
    if len(sys.argv)>1 and sys.argv[1]=="--inside":inside(sys.argv[2],sys.argv[3:])
    if len(sys.argv)>1 and sys.argv[1]=="--netns":net_namespace(json.loads(sys.argv[2]))
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--candidate",required=True);p.add_argument("--candidate-ro",action="store_true")
    mode=p.add_mutually_exclusive_group(required=True)
    for label in ("direct","fake","no-api"):mode.add_argument("--"+label,action="store_true")
    p.add_argument("--model",default="deepseek-flash");p.add_argument("--run-id",required=True);p.add_argument("--log",required=True)
    p.add_argument("--max-requests",type=int,default=20);p.add_argument("--max-output-tokens",type=int,default=0);p.add_argument("--max-total-output-tokens",type=int,default=0);p.add_argument("--max-response-bytes",type=int,default=MAX_RESPONSE);p.add_argument("--upstream-timeout",type=int,default=300);p.add_argument("--timeout",type=int,default=1800)
    p.add_argument("--observe-source-delta",action="store_true")
    p.add_argument("--node");p.add_argument("--pi-root");p.add_argument("--ro",action="append",nargs=2,default=[]);p.add_argument("--env",action="append",nargs=2,default=[]);p.add_argument("command",nargs=argparse.REMAINDER);a=p.parse_args()
    candidate=pathlib.Path(a.candidate).resolve(strict=True);log=pathlib.Path(a.log).resolve()
    if not candidate.is_dir() or candidate==pathlib.Path("/") or candidate in THIS.parents or candidate in log.parents: p.error("candidate must be isolated directory, not contain launcher/log")
    if a.model!="deepseek-flash":p.error("only the user authorized exact model is permitted")
    if a.max_requests<1 or a.max_output_tokens<0 or not 1<=a.max_response_bytes<=MAX_RESPONSE or a.timeout<1 or a.upstream_timeout<1:p.error("invalid limits")
    if not a.no_api and (a.max_total_output_tokens<=0 or a.max_output_tokens<=0):p.error("positive arm and cumulative output caps required")
    if a.direct and (a.max_total_output_tokens!=163840 or a.max_output_tokens not in (8192,16384) or a.max_requests!=20):p.error("live budget must match preregistered caps")
    if a.direct:p.error("sanitized reproducibility copy does not permit live upstream")
    key=None
    if a.direct and not key:p.error("trusted parent must receive BENCH_UPSTREAM_KEY")
    for k,v in a.env:
        if k=="QUENCH_EVAL_MAX_OUTPUT_TOKENS" and v==str(a.max_output_tokens) and a.max_output_tokens in (8192,16384):continue
        if k in {"HOME","PI_CODING_AGENT_DIR","QUENCH_API_BASE","QUENCH_MODEL","LD_PRELOAD","NODE_OPTIONS"} or any(x in k.upper() for x in ("KEY","TOKEN","SECRET","AUTH","PROXY")):p.error("credentials or critical overrides not permitted")
    ro=[]
    for src,dst in a.ro:
        s=pathlib.Path(src).resolve(strict=True)
        if s in (pathlib.Path("/"),pathlib.Path("/home"),pathlib.Path("/etc"),pathlib.Path("/tmp"),pathlib.Path("/run"),pathlib.Path("/proc"),pathlib.Path("/sys"),pathlib.Path.home()) or s in candidate.parents or s in log.parents or s in THIS.parents:p.error("broad host mount refused")
        if not dst.startswith("/") or dst in ("/","/work","/home","/run","/proc","/dev","/tmp","/usr"):p.error("unsafe guest mount")
        ro.append([str(s),dst])
    command=a.command[1:] if a.command[:1]==["--"] else a.command
    if not command:p.error("command required after --")
    if any(x=="--api-key" or x.startswith("--api-key=") or (key and key in x) for x in command):p.error("never pass a real API key to candidate")
    if a.node and not pathlib.Path(a.node).resolve(strict=True).is_file():p.error("--node must be one executable file")
    if a.pi_root:
        pi=pathlib.Path(a.pi_root).resolve(strict=True)
        if not (pi/"@earendil-works/pi-coding-agent/dist/bundle/cli.js").is_file():p.error("--pi-root must point to pinned Pi node_modules")
        if pi in candidate.parents or pi in log.parents or pi in THIS.parents or pi in (pathlib.Path.home(),pathlib.Path("/usr"),pathlib.Path("/opt")):p.error("broad Pi mount refused")
    log.parent.mkdir(parents=True,exist_ok=True)
    # Child env never contains key, proxy, host HOME or any credentials.
    childenv={"PATH":"/usr/bin:/bin","LANG":"C.UTF-8"}
    cfg={"candidate":str(candidate),"candidate_ro":a.candidate_ro,"model":a.model,"no_api":a.no_api,"node":str(pathlib.Path(a.node).resolve(strict=True)) if a.node else None,"pi_root":str(pathlib.Path(a.pi_root).resolve(strict=True)) if a.pi_root else None,"ro":ro,"env":a.env,"command":command,"max_response_bytes":a.max_response_bytes}
    observer=None
    if a.observe_source_delta and not a.no_api:
        # Loaded only by the trusted host process, not by the bwrap candidate.
        # No source paths/hashes enter telemetry; unavailable observation never affects grade.
        try:
            from source_delta import SourceDeltaObserver
            observer=SourceDeltaObserver(candidate)
        except Exception:
            class UnknownObserver:
                def observe(self,index):return {"status":"unknown","reason":"observer_setup_failed"}
                def finish(self):return {"status":"unknown","reason":"observer_setup_failed"}
            observer=UnknownObserver()
    parent=child=None
    if not a.no_api:
        parent,child=tcp_pair();cfg["fd"]=child.fileno()
    p=subprocess.Popen(["/usr/bin/unshare","-Urn","/usr/bin/python3",str(THIS),"--netns",json.dumps(cfg)],env=childenv,pass_fds=(child.fileno(),) if child else (),start_new_session=True)
    if child:child.close()
    if parent:threading.Thread(target=host_broker,args=(parent,a,key,observer),daemon=True).start()
    def stop(signum,frame):
        try:os.killpg(p.pid,signal.SIGTERM)
        except ProcessLookupError:pass
        raise SystemExit(128+signum)
    for sig in (signal.SIGTERM,signal.SIGINT):signal.signal(sig,stop)
    try:rc=p.wait(timeout=a.timeout)
    except subprocess.TimeoutExpired:
        try:os.killpg(p.pid,signal.SIGKILL)
        except ProcessLookupError:pass
        p.wait();rc=124
    finally:
        if parent:parent.close()
        if observer is not None:
            try:
                if p.poll() is None:observed={"status":"unknown","reason":"candidate_stop_unverified"}
                else:
                    observed=observer.finish()
                    if observed is None:observed=observer.report()
            except Exception:observed={"status":"unknown","reason":"observer_exception"}
            try:safe_log(a.log,{"run_id":a.run_id,"event":"source_delta_terminal","source_delta":observed})
            except OSError:pass
            try:
                if hasattr(observer,"close"):observer.close()
            except Exception:pass
    raise SystemExit(rc)
if __name__=="__main__":main()
