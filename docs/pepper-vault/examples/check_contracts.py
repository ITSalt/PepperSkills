"""Offline checks for Pepper Vault specification examples. No Vault runtime required."""
import json
from pathlib import Path

from jsonschema import Draft202012Validator

HERE = Path(__file__).parent
checks = []


def read(name):
    return json.loads((HERE / (name + ".json")).read_text(encoding="utf-8"))


def validator(name):
    schema = read(name + ".schema")
    Draft202012Validator.check_schema(schema)
    return Draft202012Validator(schema)


schemas = {p.name.split(".")[0]: validator(p.name.split(".")[0])
           for p in HERE.glob("*.schema.json")}


def check(kind, data, expected=True):
    valid = schemas[kind].is_valid(data)
    if valid and kind == "wp":
        rows = data["requests"]
        valid = len({(r["project"], r["environment"], r["profile"]) for r in rows}) == len(rows)
    if valid != expected:
        raise ValueError(f"{kind} example #{len(checks) + 1} failed")
    checks.append(expected)


request = read("request")
status = read("status")
wp = read("WP-APP-01")
lookup = {k: request[k] for k in ("version", "request_id")}
capabilities = {"version": "1", "operations": ["run.profile"], "mode": "bound"}
error = {"version": "1", "error": "CONFLICT"}
for kind, sample in [("wp", wp), ("request", request), ("status", status),
                     ("lookup", lookup), ("capabilities", capabilities), ("error", error)]:
    check(kind, sample)
    check(kind, {**sample, "secret": "forbidden"}, False)
    for key in sample:
        check(kind, {k: v for k, v in sample.items() if k != key}, False)

item = wp["requests"][0]
if any(request[k] != v for k, v in item.items()) or status["request_id"] != request["request_id"]:
    raise ValueError("WP, request and status must describe one action")
for operation, allowed in [("run.profile", ["dev", "stage"]), ("api.call", ["stage"]),
                           ("deploy.env", ["stage", "prod"]), ("read.secret", [])]:
    for environment in ["dev", "stage", "prod", "other"]:
        change = {"environment": environment, "operation": operation}
        check("request", {**request, **change}, environment in allowed)
        check("wp", {**wp, "requests": [{**item, **change}]}, environment in allowed)
for change in [{"attempt_id": "test"}, {"version": 1}, {"version": "2"},
               {"project": "demo\n"}, {"profile": "../other"}, {"task_id": ""},
               {"request_id": request["request_id"].upper()}, {"url": "forbidden"}]:
    check("request", {**request, **change}, False)
check('wp', {**wp, 'requests': [item, {**item, 'operation': 'api.call'}]}, False)
for rows in [[], [item, item], [{**item, "profile": "p" + str(i)} for i in range(17)]]:
    check("wp", {**wp, "requests": rows}, False)
for state in ["pending", "approved", "executing", "succeeded", "failed", "denied",
              "expired", "revoked", "unknown", "done"]:
    check("status", {**status, "state": state}, state != "done")
print(f"{len(schemas)} schemas, {sum(checks)} valid and {checks.count(False)} invalid cases passed")
