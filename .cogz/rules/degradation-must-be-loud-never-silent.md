---
id: aa6fefb2-87ad-4fc6-a531-44e204535419
title: "Degradation must be loud, never silent"
type: rule
status: active
created_at: "2026-09-13T21:43:09.786665067+00:00"
updated_at: "2026-12-23T12:36:01.474726Z"
references: ["cbfb76f0-1cf9-5705-9cdd-6f4d03b82440", "047656c5-e449-58d7-b951-3b948a609cd9"]
confidence: 0.95
verified_against: ["047656c5-e449-58d7-b951-3b948a609cd9=v2:9f2947a4afb1d1844043577a02e955fe1a93a93f8eae9d7406c56b5da91fd7f7", "cbfb76f0-1cf9-5705-9cdd-6f4d03b82440=v2:bef8655199c9e4f305eb274c1b8f948bd6bf2169a59ca90fcc36783da45fa907", "cc7e17c2-8fe5-5bed-971c-5f4bc57f4227=v2:6245bf84f93877602bfafd4a96634fdecc2d2fd507cc9b33508dbc252d45d290"]
---

Every degraded or failed code path must surface a signal — `tracing::warn!` at minimum, an error return when the caller can act on it. Never `.ok()`-discard, `if let Ok(...)`-swallow, or `unwrap_or_default()`-mask a failure that changes system behavior. Graceful degradation means the system keeps working AND reports what it lost; silent degradation is indistinguishable from correct operation and is the worst failure mode for a system whose value proposition is trustworthy memory. Applies to: lock acquisition, stale-marking queries, migrations, dedup comparison-set truncation, network calls, sync errors.