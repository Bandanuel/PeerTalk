"""Isolated first-contact experiments. Keep both stdin pipes private.
Remote mode expects a trusted, authenticated stream to serve() (see report).
Only sanitized trial objects are written, never the wire messages.
"""
import argparse
import concurrent.futures
import base64
import datetime as dt
import json
import os
from pathlib import Path
import queue
import re
import socket
import sys
import subprocess
import tempfile
import threading
import time

now = time.monotonic
_EOF = object()  # JSON null means "no ticket yet", never end of the pipe.


class Worker:
    def __init__(self, binary, mode):
        self.tmp = tempfile.TemporaryDirectory(prefix="pt-contact-")
        folder = Path(self.tmp.name)
        (folder / ".pt-pair").touch()
        self.mode = mode
        self.exe = str(Path(binary).resolve())
        self.env = dict(os.environ, PT_PAIR_MODE=mode, PT_PAIR_TMP=str(folder / "peer"),
                        RUST_MIN_STACK="8388608")
        self.proc = None

    def launch(self):
        self.out = queue.Queue()
        self.proc = subprocess.Popen(
            [self.exe, "--ignored", "--nocapture", "contact_lab::contact_worker"],
            env=self.env, cwd=self.tmp.name, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, encoding="utf8")
        def drain(proc, out):
            for line in proc.stdout:
                if "FC " in line:
                    out.put(json.loads(line.split("FC ", 1)[1]))
            out.put(_EOF)
        threading.Thread(target=drain, args=(self.proc, self.out), daemon=True).start()
        return self.response()

    def response(self):
        value = self.out.get(timeout=15)
        if value is _EOF:
            raise RuntimeError("peer stopped")
        return value

    def cmd(self, *args):
        self.proc.stdin.write(json.dumps(args) + "\n")
        self.proc.stdin.flush()
        return self.response()

    def stop(self):
        if self.proc and self.proc.poll() is None:
            try:
                self.proc.stdin.close()
                self.proc.wait(timeout=5)
            except (OSError, subprocess.TimeoutExpired):
                self.proc.kill()
                self.proc.wait()
        self.proc = None

    def close(self):
        self.stop()
        self.tmp.cleanup()


class Farm:
    def __init__(self, binaries):
        self.workers = {}
        self.binaries = binaries

    def call(self, key, op, *args):
        if op == "suite":
            binary = str(Path(self.binaries[args[0]]).resolve())
            run = subprocess.run([binary,"net::routes::",
                "stability_tests::missing_database_never_discards_files_or_identity",
                "stability_tests::legacy_profile_migrates_but_incomplete_queue_keeps_attachments",
                "--test-threads=1"],
                env=dict(os.environ,RUST_MIN_STACK="16777216"),
                stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=39)
            log=run.stdout.decode("utf8","replace")
            tests=re.findall(r"^test ((?:net::routes|stability_tests)::[\w:]+) \.\.\. (ok|FAILED|ignored)",log,re.M)
            return dict(ok=run.returncode==0 and bool(tests),tests=dict(tests))
        if op == "new":
            version, mode = args
            assert key not in self.workers
            self.workers[key] = Worker(self.binaries[version], mode)
            return self.workers[key].launch()
        if op == "close":
            worker = self.workers.pop(key, None)
            if worker:
                worker.close()
            return True
        worker = self.workers[key]
        if op == "stop":
            worker.stop()
            return True
        if op == "resume":
            return worker.launch()
        return worker.cmd(op, *args)

    def close(self):
        for key in list(self.workers):
            self.call(key, "close")


def serve(stream, binaries):
    """Run only pre-staged PeerTalk test executables over an authenticated pipe."""
    farm = Farm(binaries)
    try:
        for line in stream:
            request = json.loads(line)
            if not request:
                break
            try:
                msg = {"ok": farm.call(*request)}
            except Exception as exc:
                msg = {"error": type(exc).__name__}
            stream.write((json.dumps(msg) + "\n").encode())
            stream.flush()
    finally:
        farm.close()


class Remote:
    def __init__(self, stream):
        self.lock = threading.Lock()
        self.stream = stream

    def call(self, *args):
        with self.lock:
            self.stream.write((json.dumps(args) + "\n").encode())
            self.stream.flush()
            msg = json.loads(self.stream.readline())
            if "error" in msg:
                raise RuntimeError("guest error " + msg["error"])
            return msg["ok"]


class Peer:
    def __init__(self, farm, key, row, label):
        self.call = lambda *args: farm.call(key + label, *args)
        self.log = row[label] = {"events": [], "samples": [], "sessions": []}
        self.label = label
        self.state = {}
        self.identity = None

    def launch(self, *args):
        t = now()
        v = self.call("new", *args) if args else self.call("resume")
        assert self.identity in (None, v["id"])
        self.identity = v["id"]
        self.log["sessions"].append(dict(epoch=v["epoch"], ready_us=v["ready_us"],
                                          event_offset=len(self.log["events"]), sample_offset=len(self.log["samples"]),
                                          launch_ms=round((now()-t)*1000)))

    def poll(self, marker):
        before = now()
        v = self.call("state", marker)
        after = now()
        session = self.log["sessions"][-1]
        rtt = round((after - before)*1e6)
        if rtt < session.get("rtt_us", float("inf")):
            session.update(rtt_us=rtt, controller_epoch_us=round(((before+after)/2)*1e6)-v["us"])
        self.log["events"].extend(v.pop("events"))
        self.log["samples"].extend(v.pop("samples"))
        self.state = v
        return v

    def event(self, code):
        return next((t for t, c in self.log["events"] if c == code), None)

    def ticket(self, name, kind="full"):
        data = self.call("ticket", kind)
        if data:
            self.log[name] = dict(data["meta"], us=data["us"], variant=kind)
            return data["ticket"]
        return None


def trial(host, guest, index, version, scenario="ab", origin="W", budget=45, scope="nat",
          mode="auto", warm=0, refresh_after=4, switch=None, reapply=False):
    row = dict(utc=dt.datetime.now(dt.timezone.utc).isoformat(timespec="milliseconds"),
               index=index, version=version, scenario=scenario, origin=origin, scope=scope,
               budget_s=budget, mode=mode, warm_s=warm, success=False, phase="launch")
    key = str(index)
    row["reapply"]=reapply
    if scenario=="suite":
        row.update(phase="suite",L=guest.call(key,"suite",version),W=host.call(key,"suite",version))
        row["success"]=row["L"]["ok"] and row["W"]["ok"]
        return row
    w, l = Peer(host, key, row, "W"), Peer(guest, key, row, "L")
    a, b = (w, l) if origin == "W" else (l, w)
    def observe():
        x, y = a.poll("back"), b.poll("out")
        row["elapsed_ms"] = round((now()-sent)*1000)
        return x, y
    def exchange(deadline, initial=True):
        accepted = sent_data = False
        while now() < deadline:
            x, y = observe()
            if initial and not row.get("B") and scenario in ("ab", "auto", "late", "split", "rebind"):
                if (now()-sent >= refresh_after if scenario=="rebind" else y["home"] or now()-sent > (budget/2 if reapply else budget-5)):
                    second = b.ticket("B", "udp" if scenario=="rebind" else "full")
                    if second:
                        row["B"] = True
                        row["changed"]=routes(target)!=routes(second)
                        if (row["changed"] or reapply) and scenario in ("ab", "split", "rebind") and not y["incoming"] and not accepted and not x["friend"]:
                            row["refresh_ms"] = round((now()-sent)*1000)
                            a.call("request", second)
                        if y["home"]:
                            a.call("probe")
            if y["incoming"] and not accepted and a.event("CONTACT_RECEIPT") is not None:
                row["phase"] = "confirmation"
                b.call("accept")
                accepted = True
            if x["friend"] and y["friend"] and x["path"]!="none" and y["path"]!="none":
                if not sent_data:
                    if initial:
                        row["online_ms"] = round((now()-sent)*1000)
                        row["transport"] = x["path"]
                    row["phase"] = "delivery"
                    a.call("send","out")
                    b.call("send","back")
                    sent_data = True
                else:
                    count = 1 if initial else 2
                    if all(z["received"]==count and z["ack"]>=count for z in (x,y)):
                        row["phase"] = "delivered"
                        return True
            time.sleep(0.075 if now()-sent<2 or accepted else 0.21)
        return False
    try:
        a.launch(version,mode)
        time.sleep(warm)
        b.launch(version,mode)
        assert a.identity != b.identity
        a.call("peer", b.identity)
        b.call("peer", a.identity)
        row["phase"]="invitation"
        if scenario in ("id","published"):
            target=b.identity
            if scenario=="published":
                t0=now()
                next_probe=t0
                while now()-t0 < 45:
                    b.poll("out")
                    a.poll("back")
                    if readback(a.log):
                        row["visible_before_input"]=True
                        break
                    if now()>=next_probe:
                        a.call("probe")
                        next_probe=now()+10.5
                    time.sleep(.2)
                row["wait_ms"]=round((now()-t0)*1000)
        else:
            target=None
            stop=now()+4
            while not target and now()<stop:
                target=b.ticket("A", "udp" if scenario=="rebind" else scenario if scenario in ("tcp","udp","relay","local","external") else "full")
                if not target:
                    time.sleep(.06)
            if not target:
                return row
            if scenario=="rebind":
                b.poll("out")
                b.call("stop")
                # Reopening alone preserves the profile's preferred UDP port.
                # Hold only that test listener while its owner rebinds.
                raw=base64.urlsafe_b64decode(target.split("/")[-1]+"===")
                assert b.label=="W" and raw[42]==4
                with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as reserved:
                    reserved.bind(("0.0.0.0",int.from_bytes(raw[47:49],"big")))
                    b.launch()
                row["port_reserved"]=True
                b.call("peer",a.identity)
            if scenario=="late":
                until=now()+45
                while not b.poll("out")["home"] and now()<until:
                    time.sleep(.2)
                target=b.ticket("B")
                row["B"]=True
                row["waited_for_relay"]=bool(b.state["home"])
        row["phase"]="await_receipt"
        sent=now()
        a.call("request",target)
        if scenario in ("ab","auto","split"):
            a.call("probe")
        row["success"]=exchange(sent+budget)
        row["first_contact"]=row["success"]
        if row["success"]:
            row["delivery_ms"]=row["elapsed_ms"]
        if row["success"] and scenario in ("restart","signal","switch"):
            row["phase"]="recovery"
            if scenario=="restart":
                b.call("stop")
                b.launch()
                b.call("peer",a.identity)
            elif scenario=="signal":
                b.call("network")
            elif switch:
                switch()
            else:
                raise RuntimeError("switch callback required")
            sent=now()
            row["recovery"]=exchange(sent+budget,False)
            row["success"]=row["recovery"]
            row["recovery_ms"]=row["elapsed_ms"]
        if scenario in ("ab","auto","split") and not row.get("B"):
            until=sent+min(5.1,budget)
            while now()<until:
                b.poll("out")
                time.sleep(.2)
            other=b.ticket("B")
            row["B"]=bool(other)
            if other:
                row["changed"]=routes(target)!=routes(other)
        if scenario in ("ab", "auto", "split") and row["success"]:
            while now()-sent<5.15:
                time.sleep(.1)
        observe()
        if "changed" not in row and row.get("B") and b.log.get("B") and scenario!="rebind":
            row["changed"] = any(b.log["A"][f] != b.log["B"][f] for f in ("udp","tcp","relay"))
        if not row["success"] and row["phase"]=="await_receipt":
            codes={code for _,code in a.log["events"]}
            row["phase"]=("receipt" if "CONTACT_REQUEST_SENT" in codes else "authentication"
                if codes & {"QUIC_START","TCP_TLS_START"} else "lookup")
        return row
    except Exception as e:
        import traceback
        row.update(harness_error=type(e).__name__,line=traceback.extract_tb(e.__traceback__)[-1].lineno)
        return row
    finally:
        for p in (a,b):
            try:
                p.call("close")
            except Exception as exc:
                row["cleanup_error"]=type(exc).__name__
        # Convert machine-local time origins into offsets on the controller.
        origins=[s["controller_epoch_us"] for p in (a,b) for s in p.log["sessions"] if "controller_epoch_us" in s]
        for p in (a,b):
            for s in p.log["sessions"]:
                if "controller_epoch_us" in s:
                    s["offset_us"]=s.pop("controller_epoch_us") - min(origins)


def routes(ticket):
    # Exclude expiry, public ID and signature. Compare only in RAM.
    return base64.urlsafe_b64decode(ticket.split("/")[-1]+"===")[40:-64]


def readback(d):
    return next((t for t,c in d["events"] if c.startswith("READBACK_") and
                 c.endswith(("_RELAY_HINT","_RELAY_MATCH","_IP","_IP_AND_RELAY"))),None)


def batch(local, other, jobs, result, concurrency=1):
    path=Path(result)
    with concurrent.futures.ThreadPoolExecutor(max_workers=concurrency) as pool:
        futures=[pool.submit(trial,local,other,**job) for job in jobs]
        for future in concurrent.futures.as_completed(futures):
            row=future.result()
            with path.open("a",encoding="utf8") as f:
                f.write(json.dumps(row,separators=(",",":"))+"\n")
            print(row["index"],row["version"],row["scenario"],row["origin"],row["phase"],
                  row.get("online_ms"),row.get("harness_error",""),row.get("line",""),flush=True)


class Pipe:
    def __init__(self, reader, writer):
        self.reader = reader
        self.write = writer.write
        self.flush = writer.flush
        self.readline = reader.readline

    def __iter__(self):
        return iter(self.reader)


if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("binary",type=Path)
    parser.add_argument("result",type=Path,nargs="?")
    parser.add_argument("--serve",action="store_true")
    parser.add_argument("--scenario",default="ab",choices="ab auto id published late restart signal rebind tcp udp local external relay suite".split())
    parser.add_argument("--count",type=int,default=1)
    parser.add_argument("--mode",default="auto",choices="auto direct public lan relay isolated".split())
    parser.add_argument("--budget",type=int,default=45)
    parser.add_argument("--origin",choices=["W","L"],default="W")
    parser.add_argument("--version",default="local")
    parser.add_argument("--scope",default="remote")
    parser.add_argument("--warm",type=float,default=0)
    parser.add_argument("--refresh-after",type=float,default=4)
    parser.add_argument("--reapply",action="store_true",help="Try B even when the routes are unchanged")
    parser.add_argument("--start-index",type=int,default=1)
    parser.add_argument("--peer-cmd",nargs=argparse.REMAINDER)
    args=parser.parse_args()
    binaries={args.version:args.binary}
    if args.serve:
        serve(Pipe(sys.stdin.buffer,sys.stdout.buffer),binaries)
        sys.exit(0)
    if args.result is None:
        parser.error("result path required")
    if args.scenario=="rebind" and args.origin!="L":
        parser.error("rebind needs --origin L (local receiver)")
    farm=Farm(binaries)
    process=None
    try:
        other=farm
        if args.peer_cmd:
            process=subprocess.Popen(args.peer_cmd,stdin=subprocess.PIPE,stdout=subprocess.PIPE)
            other=Remote(Pipe(process.stdout,process.stdin))
        batch(farm,other,[dict(index=i+args.start_index,version=args.version,scenario=args.scenario,
            origin=args.origin,scope=args.scope if process else "single-host",budget=args.budget,
            mode=args.mode,warm=args.warm,refresh_after=args.refresh_after,reapply=args.reapply)
            for i in range(args.count)],args.result)
    finally:
        farm.close()
        if process:
            process.stdin.close()
            try:
                process.wait(timeout=12)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
