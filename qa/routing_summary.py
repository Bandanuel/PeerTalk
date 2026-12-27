"""Validate sanitised first_contact JSONL, count warm-up failures and show receipt timings."""
import json
import re
import statistics
import sys
from collections import defaultdict
from datetime import datetime
from pathlib import Path

TIMES = set("""a_relay_ms b_relay_ms both_online_ms common_home_ms limit_ms request_ms
incoming_ms receipt_ms accepted_ms chat_ms recovered_ms ab_ms ba_ms""".split())
MODES = set("""known public signed relay home pool1 pool2 pool3 pool4 custom combined
manual network offline silent lan""".split())
FIELDS = TIMES | set("a b index mode utc scope phase transport relay_dns_ok".split())
PHASES = {"control", "concurrent", "cycles", "baseline", "pilot", "home60", "home90", "pinned", "instrumented", "reprobe", "local"}


def validate(row):
    def require(condition):
        if not condition:
            raise ValueError("Unexpected field or invalid attempt")

    require(not row.keys() - FIELDS)
    require(row["mode"] in MODES and row.get("phase", "local") in PHASES)
    require(row["scope"] == "windows-single-host")
    require(row["transport"] in ("none", "quic-direct", "quic-relay", "tcp-tls", "quic-unselected"))
    require(row.get("relay_dns_ok") is None or type(row["relay_dns_ok"]) is bool)
    require(1 <= row["index"] <= (1000 if row["mode"] == "known" else 20) and 2000 <= row["limit_ms"] <= 180000)
    datetime.strptime(row["utc"], "%Y-%m-%dT%H:%M:%S.%fZ")
    for side in ("a", "b"):
        for event in row[side]:
            utc, code = event.split()
            datetime.strptime(utc, "%Y-%m-%dT%H:%M:%S.%fZ")
            require(re.fullmatch("[A-Z][A-Z0-9_]{0,62}", code))
    for field in TIMES:
        if row.get(field) is not None:
            require(type(row[field]) is int and 0 <= row[field] <= 181000)
    if row["receipt_ms"] is not None:
        require(row["request_ms"] <= row["receipt_ms"] <= row["accepted_ms"])
    if row["chat_ms"] is not None:
        require(row["accepted_ms"] <= row["chat_ms"])


def summarise(path):
    groups = defaultdict(list)
    seen = set()
    for n, line in enumerate(path.read_text(encoding="utf-8-sig").splitlines(), 1):
        try:
            row = json.loads(line)
            validate(row)
            group = row.get("phase", "local"), row["mode"], row["limit_ms"]
            key = group + (row["index"],)
            if key in seen:
                raise ValueError("Duplicate attempt")
            seen.add(key)
            groups[group].append(row)
        except Exception as e:
            raise ValueError(f"Invalid attempt on line {n}") from e
    if not seen:
        raise ValueError("No attempts")
    print("phase mode limit_s attempts sent both_relays same_relay receipts chat bidirectional median_receipt_ms")
    for (phase, mode, limit), rows in groups.items():
        def count(field):
            return sum(r[field] is not None for r in rows)

        latencies = [r["receipt_ms"] - r["request_ms"] for r in rows if r["receipt_ms"] is not None]
        both = sum(r.get("ab_ms") is not None and r.get("ba_ms") is not None for r in rows)
        print(phase, mode, limit // 1000, len(rows), count("request_ms"), count("both_online_ms"),
              count("common_home_ms"), len(latencies), count("chat_ms"),
              both if all("ab_ms" in r for r in rows) else "-",
              statistics.median(latencies) if latencies else "-")


if __name__ == "__main__":
    summarise(Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent / "results" / "routing.jsonl")
