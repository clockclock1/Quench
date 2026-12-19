#!/usr/bin/env python3
"""Compile the public models.dev provider catalog into Quench's offline facts.

Usage: python scripts/build_model_catalog.py api.json --date YYYY-MM-DD
Pass a local models.dev API snapshot (including one bundled with PI Desktop). This tool never contacts a server.
"""
import argparse
import hashlib
import json
from collections import defaultdict
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "crates/quench-core/src/model_catalog/snapshot.json"
# The upstream SDK supplies these first-party defaults rather than an API URL.
DEFAULT_ENDPOINTS = {
    "anthropic": ["https://api.anthropic.com"],
    "openai": ["https://api.openai.com/v1"],
    "google": ["https://generativelanguage.googleapis.com/v1beta/openai"],
    "groq": ["https://api.groq.com/openai/v1"],
    "mistral": ["https://api.mistral.ai/v1"],
    "openrouter": ["https://openrouter.ai/api/v1"],
    "perplexity": ["https://api.perplexity.ai"],
    "togetherai": ["https://api.together.xyz/v1", "https://api.together.ai/v1"],
    "xai": ["https://api.x.ai/v1"],
}
# Keep the original low/medium/high bits stable. Off is app-owned and
# intentionally not a positive capability bit. Keep this in sync with Rust.
TIERS = {"low": 1, "medium": 2, "high": 4, "minimal": 8, "xhigh": 16, "max": 32}
GENERIC_EXCLUDED = {"auto", "default", "latest", "model", "router", "chat", "assistant"}


def positive(value, minimum):
    return value if type(value) is int and minimum <= value <= 16_000_000 else None


def published(row):
    bounds = row.get("limit") or {}
    context = positive(bounds.get("context"), 1024)
    output = positive(bounds.get("output"), 1)
    if output is not None and context is not None and output >= context:
        output = context - 1
    reasoning = row.get("reasoning")
    reasoning = reasoning if type(reasoning) is bool else None
    effort = [
        o["values"]
        for o in (row.get("reasoning_options") or [])
        if isinstance(o, dict)
        and o.get("type") == "effort"
        and isinstance(o.get("values"), list)
        and all(isinstance(tier, str) for tier in o["values"])
    ]
    # A capability flag or a token budget is not a wire-level effort enum.
    # Multiple effort lists must agree; do not combine incompatible tiers.
    mask = 0 if reasoning is False else None
    if reasoning is not False:
        for values in effort:
            disclosed = 0
            for tier in values:
                disclosed |= TIERS.get(tier, 0)
            mask = disclosed if mask is None else mask & disclosed
    modalities = (row.get("modalities") or {}).get("input")
    vision = "image" in modalities if isinstance(modalities, list) else None
    return [context, output, reasoning, mask, vision]


def endpoint_key(raw):
    if not raw or "$" in raw or "{" in raw:
        return None
    url = urlsplit(raw)
    if (url.scheme != "https" or not url.hostname or url.username or
            url.password or url.port not in (None, 443) or url.query or url.fragment):
        return None
    return url.hostname.lower() + url.path.rstrip("/")


def shared_facts(rows, *, all_fields=False):
    count = len(rows)

    def bound(i):
        values = [r[i] for r in rows if r[i] is not None]
        return min(values) if values and (not all_fields or len(values) == count) else None

    reasoning_values = {row[2] for row in rows}
    reasoning = next(iter(reasoning_values)) if len(reasoning_values) == 1 else None
    vision_values = {row[4] for row in rows}
    vision = next(iter(vision_values)) if len(vision_values) == 1 else None
    mask = None
    disclosed_masks = [row[3] for row in rows if row[3] is not None]
    if disclosed_masks:
        mask = disclosed_masks[0]
        for known in disclosed_masks[1:]:
            mask &= known
    context, output = bound(0), bound(1)
    if output is not None and context is not None and output >= context:
        output = context - 1
    return [context, output, reasoning, mask, vision]


def compile_catalog(source, date, sha256, source_url):
    providers = {}
    endpoints = defaultdict(set)
    model_rows = defaultdict(list)
    for provider, entry in source.items():
        if not isinstance(entry, dict):
            continue
        records = {}
        for model, row in (entry.get("models") or {}).items():
            if not isinstance(row, dict) or not model or len(model) > 256 or model != model.strip():
                continue
            if "text" not in (row.get("modalities") or {}).get("output", ["text"]):
                continue
            facts = published(row)
            if all(fact is None for fact in facts):
                continue
            records[model] = facts
            canonical = row.get("canonical_model_id") or f"{provider}/{model}"
            family = row.get("family")
            model_rows[model].append((canonical.split("/", 1)[0], family, canonical, facts))
        if records:
            providers[provider] = records
            for url in [entry.get("api"), *DEFAULT_ENDPOINTS.get(provider, [])]:
                if key := endpoint_key(url):
                    endpoints[key].add(provider)

    generic = {}
    for model, rows in model_rows.items():
        if model.lower() in GENERIC_EXCLUDED:
            continue
        labs = {row[0] for row in rows}
        families = {row[1] for row in rows if row[1]}
        identities = {row[2] for row in rows}
        # Same exact ID can be an alias on several gateways. Accept it only
        # when it points to the same identity or a single lab's single family.
        if len(identities) > 1 and (len(labs) != 1 or len(families) != 1 or any(not row[1] for row in rows)):
            continue
        facts = shared_facts([row[3] for row in rows], all_fields=True)
        if not all(fact is None for fact in facts):
            generic[model] = facts
    return {
        "source": source_url,
        "date": date,
        "source_sha256": sha256,
        "providers": providers,
        "endpoints": {url: sorted(ids) for url, ids in endpoints.items()},
        "generic": generic,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("--date", required=True)
    parser.add_argument("--source-url", default="https://models.dev/api.json")
    args = parser.parse_args()
    from datetime import date
    date.fromisoformat(args.date)
    raw = args.input.read_bytes()
    data = compile_catalog(json.loads(raw), args.date, hashlib.sha256(raw).hexdigest(), args.source_url)
    if len(data["providers"]) < 30 or len(data["generic"]) < 1000:
        raise SystemExit("unexpectedly small models.dev catalog; no snapshot written")
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    # Stable per-record lines make refresh reviews manageable without shipping unused fields.
    with OUTPUT.open("w", encoding="utf8", newline="\n") as handle:
        def line(value):
            return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
        handle.write("{\n")
        for key in ("source", "date", "source_sha256"):
            handle.write(f"{line(key)}:{line(data[key])},\n")
        handle.write('"endpoints":{\n')
        handle.write(",\n".join(f"{line(k)}:{line(v)}" for k, v in sorted(data["endpoints"].items())))
        handle.write('\n},\n"providers":{\n')
        handle.write(",\n".join(f"{line(k)}:{line(v)}" for k, v in sorted(data["providers"].items())))
        handle.write('\n},\n"generic":{\n')
        handle.write(",\n".join(f"{line(k)}:{line(v)}" for k, v in sorted(data["generic"].items())))
        handle.write("\n}\n}\n")
    print(f'{len(data["providers"])} providers; {sum(map(len, data["providers"].values()))} provider records; '
          f'{len(data["generic"])} relay IDs; {OUTPUT.stat().st_size} bytes')
    print("source sha256", data["source_sha256"])


if __name__ == "__main__":
    main()
