"""Offline field worksheet. Use --new FILE or --report FILE. Never collect logs."""
import argparse
import csv
import itertools
import math
from collections import defaultdict
from datetime import datetime

pairs = ("Win-Win", "Win-Linux", "Win-Android", "Linux-Linux", "Linux-Android", "Android-Android")
nets = ("lan", "home-home", "home-mobile", "mobile-mobile")
paths = ("id", "signed", "relay", "tcp")
columns = "pair network vpn method trial utc discovery_a discovery_b relay_state transport receipt_ms chat_ms ab ba recovery_ms result".split()
codes = {"NOT_RUN", "UNAVAILABLE", "OK", "DNS", "PKARR", "DHT", "NO_ADDRESS", "RELAY", "NAT_UNKNOWN",
         "QUIC", "TCP", "TLS", "PROTOCOL", "CONTACT", "DELIVERY", "RECOVERY", "TIMEOUT"}

def cases():
    for pair, net, method in itertools.product(pairs, nets, paths):
        for vpn in (("off",) if net=="lan" else ("off","on")):
            yield pair, net, vpn, method

def generate(file, repeat):
    with open(file,"x",encoding="utf8",newline="") as f:
        table=csv.writer(f,lineterminator="\n")
        table.writerow(columns)
        for case in cases():
            for number in range(1, repeat+1):
                table.writerow([*case,number,*[""]*10,"NOT_RUN"])

def percentile(values,p):
    return sorted(values)[math.ceil(len(values)*p)-1] if values else "-"

def report(file):
    groups=defaultdict(list)
    skipped=0
    seen=set()
    valid=set(cases())
    with open(file,encoding="utf-8-sig",newline="") as f:
        reader=csv.DictReader(f)
        if reader.fieldnames!=columns:
            raise ValueError("Wrong columns")
        for line,r in enumerate(reader,2):
            key=tuple(r[k] for k in columns[:4])
            index=(key,int(r["trial"]))
            if key not in valid or r["result"] not in codes or index in seen:
                raise ValueError(f"Invalid/duplicate row {line}")
            seen.add(index)
            if r["result"] in ("NOT_RUN","UNAVAILABLE"):
                skipped+=1
                continue
            datetime.strptime(r["utc"],"%Y-%m-%dT%H:%M:%SZ")
            if any(r[k] not in ("id","signed","dns","dht","pkarr","mdns","none","mixed") for k in ("discovery_a","discovery_b")):
                raise ValueError(f"Invalid discovery at {line}")
            if r["relay_state"] not in ("same","different","unknown","off","none","one"):
                raise ValueError(f"Invalid relay state at {line}")
            if r["transport"] not in ("direct","relay","tcp","none"):
                raise ValueError(f"Invalid transport at {line}")
            for k in ("receipt_ms","chat_ms","recovery_ms"):
                if r[k] and not 0<=int(r[k])<=86400000:
                    raise ValueError(f"Invalid duration at {line}")
            if r["result"]=="OK":
                if r["ab"]!="1" or r["ba"]!="1" or r["transport"]=="none" or int(r["chat_ms"])<int(r["receipt_ms"]):
                    raise ValueError(f"Missing receipt or delivery at {line}")
                if key[3] in ("tcp","relay") and r["transport"]!=key[3]:
                    raise ValueError(f"Forced transport mismatch at {line}")
            groups[key].append(r)
    print("not run or unavailable",skipped)
    for key,rows in sorted(groups.items()):
        success=[r for r in rows if r["result"]=="OK"]
        print(*key,len(success),"/",len(rows),round(100*len(success)/len(rows),2),"%")
        for k in ("receipt_ms","chat_ms","recovery_ms"):
            values=[int(r[k]) for r in rows if r[k]]
            print(k,"n",len(values),"p50",percentile(values,.5),"p95",percentile(values,.95))
        print({code:sum(r["result"]==code for r in rows) for code in sorted({r["result"] for r in rows})})

if __name__=="__main__":
    cli=argparse.ArgumentParser()
    action=cli.add_mutually_exclusive_group(required=True)
    action.add_argument("--new")
    action.add_argument("--report")
    cli.add_argument("--repeat",type=int,default=1)
    args=cli.parse_args()
    if not 1<=args.repeat<=1000:
        cli.error("repeat must be between 1 and 1000")
    if args.new:
        generate(args.new,args.repeat)
    else:
        report(args.report)
