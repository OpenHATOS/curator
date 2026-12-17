---
name: curator
description: A night gallery for a self-hosted cargo registry, where every crate hangs with a label that says who holds it.
colors:
  label: "#e8ecf0"
  label-lit: "#f1f4f7"
  label-ink: "#0f141b"
  label-muted: "#39424e"
  label-subtle: "#4d5764"
  label-rule: "#c5ccd4"
  label-patina: "#196157"
  label-amber: "#855216"
  label-red: "#b91c1c"
  wall: "#17212e"
  chrome: "#0f1722"
  panel: "#121b27"
  elevated: "#1f2c3c"
  hairline: "#253244"
  hairline-strong: "#2c3b4f"
  text: "#c9d2dc"
  text-highlighted: "#f1f4f7"
  text-toned: "#9aa7b5"
  text-muted: "#8c9aa9"
  text-dimmed: "#7d8a99"
  patina: "#4f9a8f"
  spotlight: "#d9a441"
  refusal: "#f06b6b"
typography:
  headline:
    fontFamily: "system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif"
    fontSize: "1.375rem"
    fontWeight: 650
    lineHeight: 1.25
    letterSpacing: "-0.01em"
  label-title:
    fontFamily: "system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif"
    fontSize: "1.1875rem"
    fontWeight: 700
    lineHeight: 1.25
    letterSpacing: "-0.01em"
  title:
    fontFamily: "system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif"
    fontSize: "1rem"
    fontWeight: 650
    lineHeight: 1.35
  subtitle:
    fontFamily: "system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif"
    fontSize: "0.875rem"
    fontWeight: 600
    lineHeight: 1.35
  body:
    fontFamily: "system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif"
    fontSize: "0.875rem"
    fontWeight: 400
    lineHeight: 1.45
    fontFeature: "tnum"
  label:
    fontFamily: "system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif"
    fontSize: "0.75rem"
    fontWeight: 400
    lineHeight: 1.33
    fontFeature: "tnum"
  credit:
    fontFamily: "system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif"
    fontSize: "0.6875rem"
    fontWeight: 400
    lineHeight: 1.45
    fontFeature: "tnum"
  mono:
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, Liberation Mono, monospace"
    fontSize: "0.75rem"
    fontWeight: 400
    lineHeight: 1.33
rounded:
  label: "2px"
  control: "6px"
  full: "9999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
  section: "28px"
  page: "36px"
components:
  button-primary:
    backgroundColor: "{colors.label}"
    textColor: "{colors.label-ink}"
    rounded: "{rounded.control}"
    padding: "6px 10px"
  button-primary-hover:
    backgroundColor: "{colors.label-lit}"
  button-outline:
    backgroundColor: "transparent"
    textColor: "{colors.text}"
    rounded: "{rounded.control}"
    padding: "6px 10px"
  button-outline-hover:
    backgroundColor: "{colors.elevated}"
  collection-label:
    backgroundColor: "{colors.label}"
    textColor: "{colors.label-ink}"
    typography: "{typography.label-title}"
    rounded: "{rounded.label}"
    padding: "16px 18px"
  collection-label-hover:
    backgroundColor: "{colors.label-lit}"
  crate-tag:
    backgroundColor: "{colors.label}"
    textColor: "{colors.label-ink}"
    rounded: "{rounded.label}"
    padding: "10px 12px"
  input:
    backgroundColor: "{colors.wall}"
    textColor: "{colors.text-highlighted}"
    rounded: "{rounded.control}"
    padding: "0 12px"
    height: "36px"
  input-search:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.text-highlighted}"
    rounded: "{rounded.control}"
    padding: "0 40px 0 32px"
    height: "32px"
  nav-item:
    backgroundColor: "transparent"
    textColor: "{colors.text-toned}"
    rounded: "{rounded.control}"
    padding: "6px 12px"
  nav-item-active:
    backgroundColor: "{colors.elevated}"
    textColor: "{colors.text-highlighted}"
  degraded-notice:
    backgroundColor: "{colors.elevated}"
    textColor: "{colors.label}"
    rounded: "{rounded.label}"
    padding: "12px 16px"
  panel:
    backgroundColor: "{colors.panel}"
    textColor: "{colors.text}"
    rounded: "{rounded.control}"
---

# Design System: curator

## Overview

**Creative North Star: "The Night Gallery"**

Curator is a collection hung on a dark wall after hours. The wall, the chrome bar and the panels are three close slates of blue-black; against them the only bright surfaces are the object labels, light cards with dark ink that name a crate or a repository, say what kind of thing it is, and end in a hairline-ruled credit line stating who holds it: "On loan from index.crates.io", "Permanent collection · private", "Hanging order: private → crates-io". Ownership is never a buried column; it is the caption on every object.

The console is dense and quiet. It is an operator's tool visited occasionally, late, on a large monitor, so it keeps night-vision discipline: low-luminance grounds, one light material for the things that matter, and colour reserved for state. Health is said in a plain sentence under the page title, never in KPI cards. Standard controls (Nuxt UI buttons, inputs, tables, badges) do the acting; the labels do the telling.

It is related to zorva's console by its near-black chrome bar and system sans, without copying it. It refuses the category's KPI-card dashboard, playful or cute treatments, and decorative colour.

**Key Characteristics:**
- Three dark grounds (wall, chrome, panel) and one light object-label material.
- Every crate and repository carries a credit line under a hairline rule.
- Colour means state: teal healthy or permanent, amber degraded, red refusing. Nothing else is coloured.
- System sans throughout, tabular figures for every number.
- Labels have near-square 2px corners; controls have 6px corners.

## Colors

A cool slate night with one light paper material and three state colours used only when a state is true.

### Primary
- **Label Paper** (label): the object-label surface for collection labels and crate tags, and the fill of primary buttons, switches and checkboxes. Primary is the light label neutral; it is not a hue.
- **Lit Label** (label-lit): the label and primary button on hover, as if a lamp came up on it.
- **Label Ink** (label-ink): title and button text on label paper.
- **Label Muted / Label Subtle** (label-muted, label-subtle): the kind line and the ordinary credit and state lines on a label.
- **Credit Rule** (label-rule): the 1px hairline above every credit line.

### Secondary (state)
- **Patina Teal** (patina): healthy state dots and `success` badges (local repo kind, publish scope). On a label, the darker **Label Patina** (label-patina) sets the bold "Permanent collection" credit line.
- **Spotlight Amber** (spotlight): degraded and warning state only (the degraded dot and its 3px outline, the degraded notice border at 35-40% and its icon, the health sentence when an upstream is failing, `warning` badges such as "upstream yanked"), plus the focus ring, input focus border, text caret and selection tint. On a label, **Label Amber** (label-amber) sets the degraded state line.
- **Refusal Red** (refusal): fail-closed refusals and destructive actions (`error` buttons such as "Release name", refusing states). On a label, **Label Red** (label-red) sets the refusing state line.

### Neutral
- **Gallery Wall** (wall): the page ground and form-field fill.
- **Chrome** (chrome): the 52px top bar and code/token wells; the darkest slate.
- **Panel** (panel): side nav, cards, modals, table containers, the scrollbar track.
- **Elevated** (elevated): active nav item, hover fills, the degraded notice ground.
- **Hairline / Hairline Strong** (hairline, hairline-strong): dividers, card rings and table rules; input and select borders.
- **Text ramp**: body text (text), headings and values (text-highlighted), secondary and nav text (text-toned), meta lines, placeholders and table headers (text-muted), the faintest captions (text-dimmed).

The full 50-950 scales live in `web/app/assets/css/main.css` as `gallery`, `spotlight`, `patina` and `refusal`, wired to Nuxt UI in `web/app/app.config.ts` (primary and neutral both `gallery`).

### Named Rules
**The Spotlight Rule.** Amber means "look here, something is degraded" or "this has focus". It is never an action colour, a link colour, a brand accent or a badge for something that is merely important. If nothing is degraded and nothing is focused, a screen has no amber on it.

**The Refusal Rule.** Red appears only when curator refuses something or when an action destroys something. Section headings such as "Danger zone" or "Release this name" stay in ink; only the destructive button is red.

**The One Light Material Rule.** The light label paper is the only bright surface. Primary buttons borrow it; nothing else (no light cards, banners or panels) does.

## Typography

**Display Font:** none; the console has no display role.
**Body Font:** system-ui (with -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif)
**Label/Mono Font:** ui-monospace (with SFMono-Regular, Menlo, Consolas, Liberation Mono) for audit actions, JSON details, base URLs and token values.

**Character:** a working system sans at small sizes and firm weights (600-700), with tabular figures set on `body` and every table, so version counts, sizes and times line up like a catalogue.

### Hierarchy
- **Headline** (650, 22px, 1.25, -0.01em, balanced wrap): the single page title.
- **Label Title** (700, 19px, ~1.25, -0.01em): a repository name on a collection label. Compact labels and crate tags use 14px bold.
- **Title** (650, 16px, 1.35): section headings ("Crates", "Recent activity").
- **Subtitle** (600, 14px, 1.35): sub-section headings.
- **Body** (400, 14px, 1.45): base size for the whole console, including tables.
- **Label** (400, 12-13px): kind lines, state lines, the inventory summary, table headers (500).
- **Credit** (400 or 600 when permanent, 11-12px): the credit line under the rule.
- **Nav group heading** (500, 11px, 0.08em tracking, uppercase): only the "Access" and "Server" groups in the side nav.

### Named Rules
**The Tabular Rule.** Every number is set in tabular figures. A new surface that shows counts, versions, sizes or times inherits `tabular-nums`; it never opts out.

**The Caption Order Rule.** A label reads top to bottom as title, kind line, optional live state line, then the hairline and the credit line. Don't reorder it or add lines above the title.

## Layout

An application shell: a sticky 52px chrome bar (wordmark "curator" at 17px bold with "OpenHATOS" beside it, a crate search with a ⌘K hint, the identity as "name · role", and Logout), a 212px panel-coloured side nav from 768px up, and a main column padded 16px, 24px from 640px and 36px from 1024px (top 24px, 28px at large). Page content caps at `max-w-6xl` and stacks sections 28px apart.

Repository labels hang three to a row in precedence order (the virtual registry's members in order, then the virtual registry). Crate tags hang in a dense four-column grid with 10px gaps. Tables sit in a panel container with hairline rules and 16px by 10px cells.

Below 768px the side nav becomes a 256px drawer under the bar with a 50% black scrim; below 640px the search moves into the drawer. Below 640px wide tables give way: the crates list becomes a stack of crate tags and version rows collapse to two lines (version · state, then checksum · action).

## Elevation & Depth

Flat. Depth is tonal: chrome is darker than the wall, panels sit between, and the elevated slate marks hover and selection. Containers are separated by 1px hairline rings, not shadows. The light labels carry no shadow; their contrast against the wall is the lift.

### Shadow Vocabulary
- **State halo** (`box-shadow: 0 0 0 4px rgba(217,164,65,0.25)`, or the refusal red at 0.22): a soft ring around a degraded or refusing state dot. It is a glow, not an offset shadow.
- **Drawer** (Tailwind `shadow-xl`): only the mobile nav drawer.

### Named Rules
**The Lit-Not-Lifted Rule.** Hover brightens a label (label to label-lit) or fills a row with the elevated slate; nothing translates or casts a shadow.

## Shapes

Near-square object labels (2px) against softly rounded controls (6px for buttons, inputs, selects, nav items, cards and modals). State dots are 9px circles. The degraded and refusing label state is a 2px outline offset 3px around the label, in the state colour. The amber notice uses the label's 2px corner so it reads as a placed card, not a toast.

## Components

### Collection Label (signature)
The object label for a repository. Label paper, label ink, 2px corners, 16px by 18px padding (14px by 10px compact). Title in Label Title type; kind line ("Remote cache", "Local collection", "Virtual registry · 2 sources"); a live state line ("1 crate · last publish 18 minutes ago", "Checked 18 minutes ago", "Serves first: private"); then a 1px credit rule and the credit line. A 9px state dot sits top right: patina when healthy, amber with halo and outline when degraded, red when refusing. Linked labels lighten on hover and take the amber focus ring. The remote host appears only in the credit line.

### Crate Tag
The compact label for one crate: bold name, "latest · N versions", rule, credit line. 10px by 12px padding, truncating text. Permanent-collection crates set the credit in bold label patina.

### Buttons
- **Shape:** gently rounded (6px), 150ms colour transition.
- **Primary:** label paper with label ink. Used for the main action of a form or page ("New repository", "Save settings").
- **Outline (neutral):** the common secondary action, including Logout and pagination.
- **Ghost / Subtle:** low-weight row actions.
- **Error:** red, only for destructive actions.
- **Focus:** 2px amber outline, 2px offset.

### Links
Action links are text-colour (#c9d2dc) and underline on hover with a 3px offset. They are never amber.

### Inputs / Fields
- **Style:** wall-coloured fill, 1px hairline-strong border, 6px corners, 36px tall, highlighted text, muted placeholder, amber caret.
- **Focus:** the border turns amber; no glow.
- **Select:** native `<select>` themed through the `gallery-select` class with a Lucide chevron in muted grey (SelectWrap).
- **Disabled:** 60% opacity.

### Navigation
Panel-coloured side nav, 14px items with 16px Lucide icons, 6px corners, 6px by 12px padding. Default text-toned; hover fills elevated at 60%; active is the elevated fill with highlighted, medium-weight text. Groups after the first carry an 11px uppercase heading.

### Degraded Notice
A single pattern for degraded states: elevated ground, 2px corners, a 1px amber border at 35-40% opacity, a triangle-alert icon in amber, and plain-sentence body text that says what still works ("Cached crates remain available; uncached lookups fail closed").

### Tables
Inside a panel container: header row 12px medium muted, cells 16px by 10px, hairline row rules, audit actions in 12px mono. An unremarkable state shows a muted em dash, so only real states (yanked, upstream yanked, override) appear as badges.

### Badges
Nuxt UI subtle badges: neutral by default, success (patina) for local kind and publish scope, warning (amber) only for degraded facts such as "upstream yanked", error for refusals.

## Do's and Don'ts

### Do:
- **Do** give every crate and repository a credit line under a hairline rule, using the wording from `web/app/utils/credit.ts`.
- **Do** hang repository labels in precedence order, not alphabetically.
- **Do** state health as one plain sentence under the page title ("cargo is safe: every source answering."), turning amber only when a source is failing.
- **Do** use the light label paper for primary buttons and the elevated slate for hover and active fills.
- **Do** set every number in tabular figures.
- **Do** keep amber to degraded state, focus, caret and selection.

### Don't:
- **Don't** use amber for actions, links, brand emphasis, or badges that are merely important.
- **Don't** use red for headings or warnings; only refusals and destructive buttons are red.
- **Don't** build KPI or stat cards; health is a sentence and inventory is a one-line summary.
- **Don't** add a second light surface (light cards, banners, panels) beside the object labels.
- **Don't** put shadows or hover lifts on labels, cards or panels.
- **Don't** put kicker or eyebrow text above page titles or labels.
- **Don't** repeat the remote host in a label's kind line; the credit line carries it.
