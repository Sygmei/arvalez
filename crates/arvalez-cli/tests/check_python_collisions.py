"""Exercise a client generated from a specification full of hostile names.

Usage: check_python_collisions.py <src dir> <package> <full|mini> <spec.json>

Collisions in Python mostly surface at run time, or not at all: a shadowed
import, a field that replaces another, a method that overrides the client's
own. So this imports the package, round-trips every field and enum value, and
calls every operation and pagination helper against a mock transport.
"""
import inspect
import json
import sys
import warnings

warnings.simplefilter("ignore")
sys.path.insert(0, sys.argv[1])
package_name, mini = sys.argv[2], sys.argv[3] == "mini"
spec = json.load(open(sys.argv[4]))

import httpx
from pydantic import BaseModel

package = __import__(package_name)
models = __import__(package_name + ".models", fromlist=["models"])
client_module = __import__(package_name + ".client", fromlist=["client"])
if not mini:
    utils = __import__(package_name + ".utils", fromlist=["utils"])
    assert package.ApiClient is client_module.AsyncApiClient, "package export ApiClient is shadowed"
    assert package.AsyncApiClient is client_module.AsyncApiClient, "package export AsyncApiClient is shadowed"
    assert package.SyncApiClient is client_module.SyncApiClient, "package export SyncApiClient is shadowed"
    assert package.RequestOptions is utils.RequestOptions, "package export RequestOptions is shadowed"
    assert package.ErrorHandler is utils.ErrorHandler, "package export ErrorHandler is shadowed"

schemas = spec["components"]["schemas"]
classes = [
    value for value in vars(models).values()
    if inspect.isclass(value) and issubclass(value, BaseModel) and value.__module__ == models.__name__
]
for cls in classes:
    cls.model_rebuild(force=True)


def sample(schema):
    if "$ref" in schema:
        target = schemas[schema["$ref"].rsplit("/", 1)[1]]
        return target["enum"][0] if "enum" in target else {}
    kind = schema.get("type")
    if isinstance(kind, list):
        kind = kind[0]
    if schema.get("format") == "uuid":
        return "5d2f0e1c-0f44-4b65-9d3b-0b8a0f6d5a11"
    if kind == "array":
        return [sample(schema["items"])]
    if kind == "object":
        return {"k": sample(schema.get("additionalProperties", {"type": "string"}))}
    return {"string": "v", "integer": 1, "number": 1.5, "boolean": True}.get(kind, 1)


# Every property of every object schema survives a round trip through the one
# class generated for it. A field overwritten by another would be lost here.
by_keys = {}
for cls in classes:
    keys = frozenset(field.alias or name for name, field in cls.model_fields.items())
    by_keys.setdefault(keys, []).append(cls)
for name, schema in schemas.items():
    if schema.get("type") != "object":
        continue
    payload = {key: sample(value) for key, value in schema.get("properties", {}).items()}
    matches = by_keys.get(frozenset(payload), [])
    assert matches, f"no generated class has exactly the fields of {name!r}: {sorted(payload)}"
    dumped = matches[0].model_validate(payload).model_dump(by_alias=True, exclude_unset=True, mode="json")
    assert set(dumped) == set(payload), f"{name!r} lost fields: {sorted(set(payload) - set(dumped))}"

# Every enum value has its own member.
enum_values = {
    frozenset(member.value for member in value)
    for value in vars(models).values()
    if inspect.isclass(value) and issubclass(value, __import__("enum").Enum) and value.__module__ == models.__name__
}
for name, schema in schemas.items():
    if "enum" in schema:
        assert frozenset(schema["enum"]) in enum_values, f"enum {name!r} lost values"

requests = []


def handle(request):
    requests.append(request)
    return httpx.Response(200, json={"items": [], "pages": 1} if request.method == "GET" else {})


def arguments(method):
    values = {}
    for name, parameter in inspect.signature(method).parameters.items():
        annotation = str(parameter.annotation)
        if not mini and name in ("request_options", "_suppress_deprecation_warning"):
            continue
        if name == "body":
            values[name] = {}
        elif annotation.startswith("list["):
            values[name] = ["a", "b"]
        elif annotation.startswith("int"):
            values[name] = 2
        else:
            values[name] = "v"
    return values


# The client's own methods. Operations with these names are emitted under another.
RUNTIME_MEMBERS = {"close", "_stringify_headers", "_stringify_header_value"} if mini else {"close", "aclose"}


def is_helper(method):
    parameters = list(inspect.signature(method).parameters.values())
    return bool(parameters) and all(p.kind is inspect.Parameter.KEYWORD_ONLY for p in parameters)


def exercise(target):
    operations = 0
    for name, method in inspect.getmembers(target, inspect.ismethod):
        # Skip the client's own members and the raw-response variants. An
        # operation may itself start with an underscore (`1` becomes `_1`).
        if name.startswith("__") or name in RUNTIME_MEMBERS:
            continue
        if str(inspect.signature(method).return_annotation) == "httpx.Response":
            continue
        result = method(**arguments(method))
        if is_helper(method):
            if "Iterator" in str(inspect.signature(method).return_annotation):
                list(result)
        else:
            operations += 1
    return operations


expected = sum(len(item) for item in spec["paths"].values())
if mini:
    with client_module.ApiClient("https://example.test", transport=httpx.MockTransport(handle)) as client:
        called = exercise(client)
else:
    with httpx.Client(base_url="https://example.test", transport=httpx.MockTransport(handle)) as http:
        client = client_module.SyncApiClient(http)
        groups = [
            value for value in vars(client).values()
            if type(value).__name__.startswith("Sync") and type(value).__name__.endswith("Api")
        ]
        called = exercise(client) + sum(exercise(group) for group in groups)
        client.close()
assert called == expected, f"{called} callable operations for {expected} in the specification"
assert len(requests) >= expected
