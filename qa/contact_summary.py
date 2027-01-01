"""Summarize sanitized contact_lab trials without subtracting unrelated clocks."""
import argparse
import collections
import csv
import json
import math
from pathlib import Path
import re
import statistics

LOOKUP = re.compile(r"^(READBACK_|FRESH_|UPDATE_|CHECK_)?(DNS|DHT|CUSTOM|PKARR)_(.+)$")
GOOD = {"RELAY_MATCH", "IP", "IP_AND_RELAY", "RELAY_HINT"}
EMPTY = {"NOT_FOUND", "EMPTY_RECORD", "NO_RESULT"}
OUTCOMES = GOOD | EMPTY | {
    "UNAVAILABLE", "TIMEOUT", "VERIFY_FAILED", "HTTP_ERROR", "SEND_FAILED",
    "ERROR", "KEY_MISMATCH", "FILTERED",
}


def quant(values):
    values = sorted(x for x in values if x is not None)
    if not values:
        return "", "", ""
    return round(statistics.median(values), 4), values[math.ceil(.95 * len(values)) - 1], max(values)


def first(events, *codes, after=0):
    return next((t for t, c in events if c in codes and t >= after), None)


def ms(t, start=0):
    return None if start is None or t is None else round((t-start)/1000, 3)


def events(log):
    # Initial session only. Local clocks restart at process launch.
    sessions = log["sessions"]
    if len(sessions) < 2:
        return log["events"]
    stop = sessions[1].get("event_offset")
    if stop is None:
        stop = next((i for i, (_, c) in enumerate(log["events"]) if i and c == "PROCESS_READY"), None)
    return log["events"][:stop]


def summarize(r, stats):
    a = r[r["origin"]]
    b = r["L" if r["origin"]=="W" else "W"]
    ae, be = events(a), events(b)
    submitted = first(ae, "REQUEST_INPUT")
    codes = [c for _,c in ae]
    stage = r["scenario"]
    if stage=="rebind" and not r.get("port_reserved"):
        stage="stable_port"
    x = {k:r[k] for k in ("index","utc","scope","version","origin","mode","budget_s","warm_s")}
    x.update(scenario=stage,reapply=r.get("reapply",False),success=r["success"] and r.get("recovery",True),
             first_contact=r.get("first_contact",r["success"]),phase=r["phase"],
             harness_error=r.get("harness_error"),cleanup_error=r.get("cleanup_error"),
             online_ms=r.get("online_ms"),delivery_ms=r.get("delivery_ms"),
             recovery=r.get("recovery"),recovery_ms=r.get("recovery_ms"),
             after_nat_restore=r.get("recovery_after_return"),
             transport=r.get("transport"),changed=r.get("changed"),refresh_ms=r.get("refresh_ms"),
             wait_ms=r.get("wait_ms"),visible_before_input=r.get("visible_before_input"),
             no_address=sum(c in ("RESOLVE_NO_ADDRESS","FRESH_NO_ADDRESS") for c in codes),
             retries=max(sum(c.startswith("ATTEMPT_") for c in codes)-1,0),
             quic_rearm=codes.count("QUIC_NEW_PATH"),tcp_fail=codes.count("TCP_TLS_FAILED"),
             quic_timeout=codes.count("QUIC_TIMEOUT"),empty=0,visible_ms=None,readback_ms=None)
    x["auth_ms"] = ms(first(ae,"QUIC_AUTH_OK","TCP_TLS_AUTH_OK",after=submitted or 0),submitted)
    x["receipt_ms"] = ms(first(ae,"CONTACT_RECEIPT",after=submitted or 0),submitted)
    x["relay_selected_ms"] = ms(first(ae,"QUIC_RELAY_SELECTED",after=submitted or 0),submitted)
    x["protocol"] = next((code for code in codes if "_PROTOCOL_" in code),None)
    x["dial_unconfirmed"] = bool(submitted is not None and x["auth_ms"] is None and
                                 ("QUIC_START" in codes or "TCP_TLS_START" in codes))
    x["mdns_match_ms"]=ms(first(ae,"MDNS_MATCH"))
    for side, ev in [("origin",ae),("recipient",be)]:
        for label, code in [("relay","RELAY_CONNECTED"),("pkarr","PUB_PKARR_RELAY_SUBMITTED"),
                            ("dht","PUB_DHT_RELAY_SUBMITTED"),("selected","RELAY_PROBE_SELECTED"),
                            ("relay_path","QUIC_RELAY_SELECTED"),("direct_path","QUIC_DIRECT_SELECTED")]:
            x[side+"_"+label+"_ms"]=ms(first(ev,code))
    for k in ("A","B"):
        data=b.get(k,{})
        x[k+"_ms"]=ms(data.get("us"))
        x[k+"_relay"]=data.get("relay")
        for ty in ("udp","tcp"):
            x[k+"_"+ty]=" ".join(data.get(ty,[]))
    def relays(peer):
        return {v["invite"]["relay"] for v in peer["samples"] if v["invite"] and v["invite"]["relay"]}
    ra, rb = relays(a),relays(b)
    x["relay_overlap"]=bool(ra & rb) if ra and rb else None
    starts = collections.defaultdict(collections.deque)
    for t,code in ae:
        m=LOOKUP.match(code)
        if not m: continue
        prefix, service, outcome=m.groups()
        scope=prefix[:-1] if prefix else "DIAL"
        key=(r["scope"],r["version"],scope,service)
        if outcome=="START":
            stats[key]["starts"]+=1
            starts[key].append(t)
        elif outcome in OUTCOMES and starts[key]:
            span=ms(t,starts[key].popleft())
            stats[key]["times"].append(span)
            stats[key]["codes"][outcome]+=1
            if outcome in GOOD:
                col="readback_ms" if prefix=="READBACK_" else "visible_ms"
                if x[col] is None:
                    x[col]=ms(t,submitted)
            if outcome in EMPTY and prefix!="READBACK_":
                x["empty"]+=1
    return x


def write(path, rows):
    if not rows:
        return
    with path.open("w",encoding="utf8",newline="") as f:
        writer=csv.DictWriter(f,fieldnames=list(rows[0]),lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("logs",nargs="+",type=Path)
    parser.add_argument("--out",type=Path,default=Path("qa/results"))
    parser.add_argument("--reviewed-failure",type=int,action="append",default=[],
        help="Keep a reviewed harness failure as an unsuccessful trial by its index.")
    args=parser.parse_args()
    args.out.mkdir(parents=True,exist_ok=True)
    stats=collections.defaultdict(lambda:dict(starts=0,times=[],codes=collections.Counter()))
    rows=[]
    for file in args.logs:
        for line in file.read_text(encoding="utf8").splitlines():
            r=json.loads(line)
            if r["scenario"]=="suite":
                continue
            if "harness_error" in r or "cleanup_error" in r:
                if r["index"] not in args.reviewed_failure:
                    raise ValueError(f"Review harness failure in trial {r['index']}")
                r["success"]=False
                r["phase"]="harness"
            rows.append(summarize(r,stats))
    rows.sort(key=lambda x:x["index"])
    if len({x["index"] for x in rows})!=len(rows):
        raise ValueError("Duplicate trial index")
    write(args.out/"fc-attempts.csv",rows)
    sources=[]
    for k,v in sorted(stats.items()):
        codes=v["codes"]
        p50,p95,maximum=quant(v["times"])
        useful=sum(codes[c] for c in GOOD)
        sources.append(dict(scope=k[0],version=k[1],lookup=k[2],source=k[3],starts=v["starts"],
            useful=useful,pct=round(100*useful/v["starts"],2),unfinished=v["starts"]-len(v["times"]),
            p50_ms=p50,p95_ms=p95,max_ms=maximum,outcomes=json.dumps(codes,sort_keys=True)))
    write(args.out/"fc-sources.csv",sources)
    keys=("scope","version","scenario","origin","mode","budget_s","warm_s","reapply")
    groups=collections.defaultdict(list)
    for row in rows:
        groups[tuple(row[k] for k in keys)].append(row)
    table=[]
    for key,g in sorted(groups.items()):
        summary=dict(zip(keys,key))
        n=sum(x["success"] for x in g)
        summary.update(n=len(g),success=n,pct=round(100*n/len(g),2))
        for c in ("empty","no_address","dial_unconfirmed","retries","quic_rearm"):
            summary[c]=sum(x[c] for x in g)
        for col in ("online_ms","auth_ms","receipt_ms","delivery_ms","recipient_relay_ms",
                    "recipient_pkarr_ms","recipient_dht_ms","readback_ms","visible_ms"):
            values=[x[col] for x in g if x[col] is not None]
            summary["n_"+col]=len(values)
            for p,value in zip(("p50","p95","max"),quant(values)):
                summary[p+"_"+col]=value
        table.append(summary)
    write(args.out/"fc-groups.csv",table)
    print(f"{sum(x['success'] for x in rows)} / {len(rows)} delivered")


if __name__=="__main__":
    main()
