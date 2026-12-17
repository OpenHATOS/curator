---
version: 1
slug: "web-app"
primary_target: "web/app"
related_targets: []
---

# Surface brief: curator web UI (web/app)

Scope: the whole authenticated console plus login (overview, crates, repos, precedence, tokens, audit, cargo setup, settings). Mode: Operate. Owner-admin visits occasionally, on a big desk monitor, often late at night; members get read-only. Behaviour, routes and API stay unchanged. Anti-goals: cute or playful; unrelated to zorva.

## Direction contract

THESIS: Every crate is an object in a collection, and its label states who holds it and where it came from. This refuses the category's KPI-card dashboard, where ownership is a buried column.

OWN-WORLD: A night gallery. Wall ground #17212e, chrome #0f1722 (zorva's near-black bar), panels #121b27. Light object labels #e8ecf0 with ink #0f141b and a hairline credit rule. Spotlight amber #d9a441 is reserved for attention; patina teal #4f9a8f for healthy or "permanent". State red only for refusals. System sans throughout, tabular figures for every number, 2px label corners.

STORY: The owner sees immediately whether cargo is safe. They read which collection holds a name and why, then act in standard controls.

FIRST VIEWPORT: 52px top bar (wordmark "curator", crate search, identity and role); 212px left nav. Overview: a title and a one-line health sentence, then three repo labels in a row (title, then a kind/source line, then a credit line with live state). Below: a dense grid of crate tags with credit lines.

FORM: 7 of 7 (Collection Label); seed:9eec9cc99dfcf9e6. Signature: the object label with its credit line ("On loan from crates.io" / "Permanent collection · private") everywhere a crate or repo appears. Raises: night-vision discipline; tabular figures; density; resolution one decision at a time.

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
