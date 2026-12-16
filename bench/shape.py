#!/usr/bin/env python3
"""Reduce an EXPLAIN plan to a comparable shape.

Deliberately written as a second, independent implementation of the same
reduction the Rust crate performs, so the two can be checked against each
other.  Costs and row estimates are dropped: the shape is what the CI gate
compares, so the shape is what the benchmark measures.
"""
import json
import sys

PG_KEYS = ("Node Type", "Relation Name", "Index Name", "Join Type",
           "Strategy", "Scan Direction", "Partial Mode")


def pg_shape(node, depth=0):
    parts = []
    label = node.get("Node Type", "?")
    bits = [label]
    for k in PG_KEYS[1:]:
        if k in node and node[k] not in (None, "", "Simple"):
            bits.append(f"{k.split()[0].lower()}={node[k]}")
    parts.append("  " * depth + " ".join(bits))
    for child in node.get("Plans", []):
        parts.extend(pg_shape(child, depth + 1))
    return parts


def pg_toprows(node):
    return float(node.get("Plan Rows", 0))


def mysql_shape(obj, depth=0):
    """MySQL/MariaDB EXPLAIN FORMAT=JSON is a nest of dicts, not a Plans list."""
    out = []
    if isinstance(obj, dict):
        if "table" in obj and isinstance(obj["table"], dict):
            t = obj["table"]
            bits = ["table=" + str(t.get("table_name"))]
            bits.append("access=" + str(t.get("access_type")))
            if t.get("key"):
                bits.append("key=" + str(t.get("key")))
            if t.get("using_index"):
                bits.append("using_index")
            out.append("  " * depth + " ".join(bits))
            out.extend(mysql_shape({k: v for k, v in t.items() if k != "table_name"}, depth + 1))
            return out
        for key in ("grouping_operation", "ordering_operation", "duplicates_removal",
                    "nested_loop", "block-nl-join", "materialized_from_subquery"):
            if key in obj:
                out.append("  " * depth + key)
                out.extend(mysql_shape(obj[key], depth + 1))
        if "message" in obj and not out:
            out.append("  " * depth + "message=" + str(obj["message"]))
        if "query_block" in obj:
            out.extend(mysql_shape(obj["query_block"], depth))
    elif isinstance(obj, list):
        for item in obj:
            out.extend(mysql_shape(item, depth))
    return out


def mysql_rows(obj):
    """Deepest/first table's estimated rows examined per scan * filtered."""
    if isinstance(obj, dict):
        if "table" in obj and isinstance(obj["table"], dict):
            t = obj["table"]
            return float(t.get("rows_produced_per_join") or t.get("rows") or 0)
        for v in obj.values():
            r = mysql_rows(v)
            if r:
                return r
    elif isinstance(obj, list):
        for v in obj:
            r = mysql_rows(v)
            if r:
                return r
    return 0.0


if __name__ == "__main__":
    engine = sys.argv[1]
    data = json.load(sys.stdin)
    if engine == "pg":
        root = data[0]["Plan"] if isinstance(data, list) else data["Plan"]
        shape = "\n".join(pg_shape(root))
        rows = pg_toprows(root)
    else:
        shape = "\n".join(mysql_shape(data))
        rows = mysql_rows(data)
    print(json.dumps({"shape": shape, "rows": rows}))
