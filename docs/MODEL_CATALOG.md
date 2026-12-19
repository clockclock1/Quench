# Offline model defaults

Quench ships selected factual fields from the [models.dev snapshot bundled with
PI Desktop](https://github.com/vastsa/PI-Desktop/blob/7f2d236333a5fcdb213556297a896b379200d3f6/apps/desktop/resources/models.dev/api.json).
The snapshot is MIT-licensed by [models.dev](https://github.com/anomalyco/models.dev/blob/dev/LICENSE);
the notice is in <../crates/quench-core/src/model_catalog/LICENSE.models.dev.txt>.
No model weights, prices, provider keys, or PI Desktop code are included. The
compiled snapshot identifies the exact source and source SHA-256.

Quench resolves values in this order:

1. A saved override for the exact service and model ID.
2. Fields explicitly disclosed by that service's model listing.
3. The bundled snapshot. A known HTTPS service route uses that publisher's
   exact model ID. Other routes may use an exact-ID shared entry for a consistent
   model identity/family. For those entries, conflicting token limits use the
   conservative common bounds; matching is case-sensitive and never based on a
   suffix. This is not a promise about a private relay's actual limits.
4. If still missing, the application keeps its normal fallback behavior.

Model IDs sent to the service are never changed. Reasoning effort choices are
limited to confirmed tiers that Quench implements. For a newly added model with a disclosed effort menu, Quench
uses an explicitly reported and supported default when available; otherwise it
preselects Medium when supported or the first known tier. Existing settings
and deliberate choices are preserved; a capability flag alone never selects an effort. An ID-only list can
still use the catalog, and an existing saved model does not need to be fetched
again. Lookup is offline; it never sends a key or service address to models.dev.

To refresh, review the upstream data and run from the repository:

    python scripts/build_model_catalog.py /path/to/api.json --date YYYY-MM-DD --source-url https://models.dev/api.json

Use an exact pinned URL for a PI Desktop bundle. Run catalog and request tests
and review the provider-specific and custom-route fixtures before release.
