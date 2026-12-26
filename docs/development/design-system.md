# ORBIT web design system

The reference for anyone changing `apps/web`. It records the decisions behind the UI so
new screens look and behave like the existing ones. Tokens live in
`apps/web/app/globals.css` and `apps/web/tailwind.config.ts`; primitives in
`apps/web/components/ui`; the frame in `apps/web/components/shell`.

## Principles

1. **An instrument, not a brochure.** Operators come to see what is running, what failed
   and what needs them. Status and the next action come first; explanation second.
2. **One loud thing per screen.** Solid colour is reserved for the primary action.
   Everything else is hairlines, tints and type weight.
3. **Flat surfaces.** Cards are bordered, never shadowed. Only overlays (dialogs, menus,
   the command palette) are elevated.
4. **Status is never colour alone.** The orbit glyph changes shape per state and always
   travels with a label (or an `aria-label` when space forces it to stand alone).
5. **Nothing is desktop-only.** Every page is reachable and usable at 360px.
6. **Plain words.** Sentence case, active voice, the user's vocabulary. An action keeps
   one name from button to toast ("Archive agent" → "Agent archived").

## Tokens

Colours are HSL triplets consumed as `hsl(var(--token))`, so alpha modifiers work
(`bg-primary/10`). Use the Tailwind names, never raw `hsl(var(...))` in class strings.

| Role | Class | Use |
|---|---|---|
| Canvas | `bg-background` | Page ground |
| Surface | `bg-card` | Cards, controls |
| Sunken | `bg-subtle`, `bg-muted` | Table headers, code blocks, hover |
| Text | `text-foreground`, `text-muted-foreground` | Body, secondary |
| Lines | `border` (default), `border-border-strong` | Hairlines, emphasised edges |
| Brand / action | `bg-primary`, `text-primary` | Primary button, links, selection |
| Selection tint | `bg-accent`, `text-accent-foreground` | Selected rows and options |
| Semantic | `success`, `warning`, `info`, `destructive` | Text, tints, borders |
| Frame | `bg-ink`, `text-ink-foreground`, `text-ink-muted`, `text-ink-accent` | Sidebar, phone bars (theme-aware) |
| Scrim | `bg-overlay/55` | Behind dialogs and sheets |

The frame (sidebar, phone bars, sign-in) follows the theme: a white rail on the light canvas
and a darker rail on the dark one. Inside a frame region set `data-ink` so focus rings use
the frame's accent.

Semantic meaning is fixed: **info** = in flight, **success** = finished well / healthy,
**warning** = waiting on a person or degraded, **destructive** = failed or irreversible.

Radius: `rounded-md` controls, `rounded-lg` grouped options and callouts, `rounded-xl`
cards and dialogs, `rounded-full` only for avatars and count pills.

## Type

- **Archivo Variable** for everything. `.font-display` (600 weight, tight tracking) is for
  page titles, dialog titles and headline figures. Only the ORBIT wordmark uses the wide cut.
- **JetBrains Mono Variable** only for things that are code: IDs, YAML/JSON, cron, logs.
  Never for labels.
- Fonts are bundled from `@fontsource-variable/*`; nothing is fetched at runtime, so
  air-gapped installs render correctly.

| Use | Classes |
|---|---|
| Page title | `font-display text-2xl sm:text-[1.75rem]` (via `PageHeader`) |
| Section / card title | `text-[15px] font-semibold` |
| Body, controls | `text-sm` (14px) |
| Secondary text, hints | `text-[13px] text-muted-foreground` |
| Smallest allowed | `text-xs` (12px) |

No text below 12px. No uppercase labels, no letter-spaced eyebrows. Use `.tabular` on
numbers that sit in columns or update in place.

## Components

| Component | File | Notes |
|---|---|---|
| `PageHeader` | `ui/page-header.tsx` | `title`, `description`, `actions`, `back` (parent link), `meta` (status and facts about the object) |
| `Section` | `ui/section.tsx` | Titled region with optional `count`, `description`, `actions` |
| `Card` | `ui/card.tsx` | Bordered surface. List cards use `overflow-hidden` and rows with `border-b last:border-b-0` |
| `Button` | `ui/button.tsx` | `default` (one per view: the sidebar's Start work counts on desktop, and an empty state repeats the header action as `outline`), `outline`, `ghost`, `destructive`, `link`; sizes `sm`, `default`, `lg`, `icon`, `icon-sm`. `loading` disables and shows a spinner. Icon-only buttons need `aria-label` |
| `Badge` | `ui/badge.tsx` | Tinted label: `secondary`, `outline`, `default`, `success`, `warning`, `info`, `destructive` |
| `Status`, `StatusGlyph` | `ui/status.tsx` | The orbit glyph. Use `ExecutionStatusBadge` / `AgentStatusBadge` from `ui/status-badge.tsx` |
| `Segmented` | `ui/segmented.tsx` | One-of-many filter or view switch (radiogroup, arrow keys). Not for navigation between pages |
| `Tabs` | `ui/tabs.tsx` | Underlined; for sections of one object |
| `LinkTabs` | `ui/link-tabs.tsx` | Tabs that are pages (routes), so each can be linked, opened in a new tab and kept across reloads; the current one has `aria-current`. `box` is a bordered strip under a title (Access, Workers), so it does not look like the row above it. `pills` is for the pages of a menu entry and is drawn by the shell only (see **Navigation**) |
| `Input`, `Textarea`, `Select` | `ui/*.tsx` | Share `controlClass`. `Select` is the native element on purpose |
| `Checkbox`, `CheckboxField` | `ui/checkbox.tsx` | Native checkbox; `CheckboxField` is the titled, fully clickable row |
| `Switch` | `ui/switch.tsx` | For settings that apply immediately |
| `Field` | `ui/field.tsx` | Label + control + hint/error; pass `optional` instead of writing "(optional)". A single control child is wired for assistive tech automatically: the label names it, the hint or error describes it (`aria-describedby`) and an error marks it invalid. Pass `htmlFor` (with the control's `id`) only when the control sits inside a wrapper |
| `ChoiceCard` | `ui/choice-card.tsx` | Radio option with title and explanation; wrap a set in `role="radiogroup"`; `roving` makes the set one tab stop (the checked card). Lay a set out with the `choice-grid` class (`choice-grid-3`, `choice-grid-4` for the most columns it may use): columns follow the width of the container, never the window, and a card is never narrower than readable text, so a set inside a two-column editor wraps on a laptop. Do not use `sm:grid-cols-*` for option cards |
| `Disclosure` | `ui/disclosure.tsx` | Collapsed group of settings most people skip ("Advanced"); `summary` says what is inside or currently set |
| `Callout` | `ui/callout.tsx` | Inline page message: `info`, `warning`, `danger`, `neutral`, with optional `action` |
| `EmptyState` | `ui/empty-state.tsx` | What belongs here plus the action that fills it |
| `DescriptionList` | `ui/description-list.tsx` | Label/value facts; `mono` for IDs |
| `Dialog` | `ui/dialog.tsx` | Tasks that need focus. `DialogFooter` sticks to the bottom of a long dialog: cancel (`outline`) left, action right, and say beside it what is missing when the action is disabled |
| `useConfirm` | `ui/confirm.tsx` | Replaces `window.confirm`. Title asks the question, button names the action, focus starts on Cancel |
| `DropdownMenu` | `ui/dropdown-menu.tsx` | Overflow actions. Destructive items last, after a separator |
| `Markdown` | `ui/markdown.tsx` | Agent answers and other model-written text, including messages in the execution timeline (folded past ~14 lines). Raw HTML is never interpreted |
| `VisibleText` | `ui/visible-text.tsx` | Text someone else wrote that a person reads before they approve it: arguments, titles, reasons, diff lines. Invisible and text-reordering characters are written out as `⟨U+202E⟩`, with words for a screen reader. For a plain string (`aria-label`, `title`) use `visibleText()` from `lib/git-review.ts` |
| `TagList` | `ui/tag-list.tsx` | A short row of tags; the rest fold behind "+N more". Use instead of a comma-joined value |
| `SkillPicker` | `skill-picker.tsx` | Choosing skills: fixed-height scrolling list, search past six items, an "All / Selected" filter, descriptions cleaned and clamped to two lines |
| `Skeleton` | `ui/skeleton.tsx` | Loading placeholder shaped like what will appear |
| `SectionRail`, `SectionPills`, `SectionCard` | `ui/section-nav.tsx` | The frame of a long editor (see **Long editors**): the desktop section list with current values, the phone step pills, and the section card with Back / Next. Every Studio uses these; do not copy them. `SectionCard keepMounted` hides a section instead of unmounting it, for one whose own state Save still reads (the sharing fields) |
| `useFormSection`, `FormSections`, `FormSection` | `ui/form-section.tsx` | The state of a long editor: the open section, its URL hash, and the focus after a move (the invalid field first, else the first control). `FormSection` draws one section of the form around it |
| `LoadFailure` | `load-failure.tsx` | The object a page is about did not load: "not found" only for a 404, "no access" for a 403, and Retry for anything else. Render it only while there is no data at all (`if (!query.data)`), never on `query.isError`: a failed background refetch must not replace a page or a half-filled form |
| `LoadError` | `ui/load-error.tsx` | A list or section did not load: the title says what, the text says why, and "Try again" refetches. Most list pages use it, so the retry is in the same place. Show it for `query.isLoadingError`, never for `query.isError`: a list that is on screen stays there |
| `LoadedChoices` | `ui/load-error.tsx` | Around the choices of a picker in a form: "Loading …" or `LoadError` until there is a list, so "none yet" is only said when it is true |
| `StaleNotice` | `ui/load-error.tsx` | Above a list that could not be read again: the rows stay, and it says that they may be out of date, why, and offers "Try again". It shows itself only for `query.isRefetchError` |

## Patterns

**Page skeleton.** `<div className="space-y-6">` → `PageHeader` → optional `Callout`s →
toolbar (search left, `Segmented` filters) → content. The shell supplies width and
padding; pages never set their own max-width.

**Lists.** Things people compare (agents, executions, decisions) are rows inside one
`Card`, with aligned columns from `md` up and a stacked two-line layout below. A column
header row (`bg-subtle text-xs font-medium text-muted-foreground`) appears once the columns do
(`ExecutionListHeader`, the agents list); compact previews such as Overview's recent list omit it.
Use cards in a grid only for a catalogue of unlike things (connectors, harnesses).

**Registry lists** (Agents, Agent teams, Skills, Team runs, Connections, Outputs, Model providers, Environments) share `components/ui/resource-list.tsx`:
`ListToolbar` with `SearchField` (always shown, left) and a `Segmented` filter with counts.
The toolbar stacks its controls on phones and, from `md` up, puts them on one row that wraps
onto the next line when they do not fit, so selects never clip. A `Segmented` control
wraps its options on phones; from
`sm` up it scrolls sideways, fading the edge that hides options and keeping the chosen one
in view (`components/ui/use-scroll-affordance.ts`, which `TabsList` uses too). Pass
`selected` to `ListRow` to tint a ticked row;
`SelectionBar` once a row is ticked (select all shown, bulk actions, clear; `floating` keeps
it out of the flow so ticking a row does not move the list — used by Model providers) — Agents and Skills
use `BulkActionsBar` there so archive/delete stay available; `ListCard` whose
header uses the same `LIST_GRID` as `ListRow`, so labels sit over their cells including the
checkbox column; rows are name · status · details · updated, with the name cell holding the
whole-row link (`ROW_LINK`) plus a small fact (`v5`, `2 agents`) and a one-line description;
`ListCount` underneath ("3 agents." / "2 of 5 agents match."). Status uses `<Status>`
glyphs: lifecycle for agents, how work arrives for teams, in use or not for skills, whether
an output will send. Lists without bulk actions (Team runs, Outputs) leave out the checkbox.

**Detail pages.** `PageHeader` with `back` and `meta`; primary action first, then
secondary buttons, then a `DropdownMenu` for rare and destructive actions. Body is
`grid lg:grid-cols-[minmax(0,1fr)_21rem]`: the work on the left, facts on the right.

**Forms.** One column of `Field`s; two columns only for short related pairs. Hints say
what the value does, not what the control is. Validate on submit and show errors next
to the field; disable the submit button only while required input is missing, and say
what is missing beside it.

**Short forms with defaults.** When most people need two answers and the rest has a good
default (Start work), show the two on one screen and fold the rest under "More options" with
`Disclosure`. Its `summary` says what the folded choices are (`wrapSummary`, so it is not cut
off), and a folded choice that stops the action is said outside it.

**Numbers and lists.** A number that links to a list uses the same filter as the list
(`lib/run-filters.ts` for runs), so both always show the same runs.

**Long editors.** An object with many groups of settings (Agent Studio) shows one
section at a time. A section nav lists every section with its current value, so it doubles
as the summary, and marks sections with errors; Save stays in view under it. Each section
ends with Back / Next. On phones the nav is a row of step pills. The URL hash names the
section (`#model`). A failed save opens the first section with a problem, whether the
form or the server found it (`validationDetails(error)` from `lib/http` gives the server's
field errors). `useUnsavedChanges(state)` asks before a link click, reload or close throws
away edits; saving navigates in code and never prompts.

**Imported text.** Descriptions written for machines (SKILL.md frontmatter) go through
`cleanDescription()` before display: YAML block markers and wrapping quotes are formatting,
not content. Clamp them (`line-clamp-2`) and put the full text in `title`.

**Unfinished features.** A control that is not wired to anything is disabled and says why
(planned harnesses, licensed features, options the API does not accept yet). Never collect
input that is then ignored.

**Destructive actions.** Always `useConfirm` with `destructive: true`, a title that
names the object, and one sentence on what is lost and whether it can be undone.
Prefer a reversible step (archive) and say so.

**States.** Every data region handles loading (`Skeleton`), error (`Callout
tone="danger"` with the server message), empty (`EmptyState`) and filtered-empty (say
that filters hide results and offer "Clear filters").

**Filters.** Client-side and instant where the set is small; otherwise keep them in the
URL (`?status=failed`) so views can be linked and survive the back button. Filter where the
data lives: never fetch a capped page and filter it in the browser (ask the API for the
team's runs, the execution's approval, the statuses in a group). A filter chip is a group a
person thinks in, and every status belongs to exactly one, so nothing is unreachable and a
tile that counts a group links to the same group.

**Selection.** Bulk actions act on the selected rows that are on screen. A selection made
under another filter or search is not counted, shown or changed.

**Execution events.** `lib/execution-events.ts` turns raw harness events into timeline
lines (`describeEvent`) and decides what belongs in the default "Story" view (`isKeyEvent`).
Teach it a new harness's event shapes there, not in the page; unknown shapes fall back to
the server's message. `components/executions/execution-timeline.tsx` is the shared view;
`lib/execution-event-filters.ts` holds its presentation-only filters. **Story / Everything**
is the baseline (key events vs every event); the type chips, tool/action text and effect
filter narrow that baseline further — "All" means all *types*, not "ignore Story".
Filters live in the URL (`?events=tools&tool=github_issues_list`), keep applying to events
that arrive on a live stream, and show a hidden count with a one-click clear. Repeated
same-tool calls fold into an expandable `tool × N` row; errors and approvals never fold.
Never put argument values or secrets in filter labels or URLs.

**Vocabulary.** One name per concept, taken from the shared source where one exists:
autonomy levels from `AUTONOMY_LEVELS` in `@orbit/contracts` via `autonomyName()`; product
names via `brandName()`; server identifiers via `humanizeIdentifier()` (never print
`camelCase` or `snake_case` keys). Times are 24-hour (`formatDateTime`).

**Words we use.** The screen word, not the API word ([ADR 0030](../decisions/0030-interface-vocabulary.md),
`docs/guide/glossary.md`):

| Say | Not |
|---|---|
| execution (titles, labels and the ID), run (verb, button, and the noun in a sentence) | work, job, "in flight" |
| harness | runtime, engine |
| worker setup | worker profile, bootstrap spec |
| worker variables, variable set | environment, environment mapping |
| notification | output (for a message sent when an execution ends) |
| audit log | logs (for who changed what) |
| connector (the kind of service), connection (your account on it) | integration |
| agent team (agents), access team (people) | team, on its own |
| Auto-approve writes for this run | any other label for that option |
| license | licence |

**Feedback.** `toast.success` for a completed action (past tense, no exclamation),
`toast.error` with the server message for a failed one. Toasts sit bottom-right, above
the tab bar on phones.

**Motion.** Only in response to an action (dialog, sheet, menu) or to show live work
(the orbiting satellite). No page-load fades. `prefers-reduced-motion` disables all of it.

### Graph canvas

The workflow canvas (`components/teams/workflow/workflow-canvas.tsx`) is the one place
that uses React Flow. Rules for it, and for any later canvas:

- The canvas is never the only way to do something. Every edit it offers is also a form
  field (the step and line panel, and the List view, which is the default on phones),
  and a read-only canvas comes with the same content as text ("Steps as text").
- A step card has its input on the left and one output per result on the right. A line
  takes the colour of the output it leaves: `success` for done, `destructive` for failed,
  `muted-foreground` for always, and `--flow-1` to `--flow-6` for a step's outcomes in
  the order they are listed. Every output is named on the card (a card with a single
  unnamed output hands on when the step is done), the legend under the canvas says what
  the colours mean, and the text list repeats each condition in words: colour is never
  the only signal. Lines carry no labels of their own, except how often a run followed
  them.
- An output with a line is a filled dot, one without is hollow. Lines that arrive at the
  same step are spread out, and a line whose straight curve would cross a step runs
  along a free lane instead.
- The mouse wheel scrolls the page, not the canvas. Zoom with the controls or a pinch.
- State that is not reached yet is dashed and dimmed; the working step spins.
- Layout: the way forward is one level line from Start, left to right. Steps in a
  column are ordered by the outputs they follow, to keep lines from crossing. A step
  that only leads back (a fix that returns to its review) hangs below that line, and
  its line leaves its output, runs underneath and goes up into the step it returns to
  (or round to its input, when another step sits under that one). Which line of a loop
  "goes back" is the one that leads nearer to Start. Lines never arc around the whole
  picture.
- Selecting a step never moves anything: the outputs no line uses yet ("failed",
  "always") float under the selected card of an editor.
- A workflow is arranged automatically until the user drags a step; positions are only
  stored then. "Tidy up" removes them again. Cards never overlap: placed steps whose
  cards would meet (a card grows with its outputs) are moved apart, the lower one down.
- A view is never smaller than readable. It takes the full width of the page, is as tall
  as the workflow needs, and is not drawn below 70% (an editor inside a page: 60%): a
  larger workflow pans, with a small map in a strip of its own, and opens whole in a
  dialog (the button next to the zoom buttons). On a phone the picture is an overview
  and the text list is open. The editor has a full-screen mode that shows everything
  and zooms with the wheel.
- A view's buttons sit in a strip of their own along the top, so they never cover a step.

## Navigation

Defined once in `lib/navigation.ts` (icons in `components/shell/nav.ts`). The menu follows what
people do, not what ORBIT stores, and it has seven entries:

| Entry | Its pages, as tabs |
|---|---|
| Overview | |
| Executions | Executions, Team runs, Schedules |
| Review | Approvals, Changes; only for a role that can decide |
| Agents | Agents, Agent teams, Skills |
| Connections | Connections, Model providers, Notifications |
| Settings | Workers, Access, General, Sign-in, License and installation, Audit log |
| Documentation | |

"Start work" is the standing primary action. An entry opens the first of its pages the role can
use, and pages the role cannot open are left out. Settings opens on General for a role that cannot
manage workers (`opens` in `NAV_ENTRIES`). The number beside Review is approvals plus
proposed changes; each tab shows its own. Settings carries a mark when no worker is online.

**Two levels of tabs, two looks.** The pages of an entry are pills *above* the page title; the
shell draws them (`AreaTabs`), a page never does. The sections of one page are a boxed strip
*under* its title (`LinkTabs`), as in Access and Workers. A page about one thing (an agent, a run,
an editor) has a back link and no pills. An editor that takes over a list's own address sets
`data-full-editor`, which hides them.

The phone bar carries four entries and "More", which opens the same menu. A role without Review
gets Start work there, or Connections when it cannot start work. `⌘K` / `Ctrl+K` opens the command
palette: every page by its own name, actions, and agents, agent teams, skills, connections, model
providers and notifications by name.

Things about the signed-in person are in the user menu at the bottom of the sidebar: **Your
account** (`/account`: details, API tokens, sign out) and the theme.

Adding a page: add it to an entry in `NAV_ENTRIES` with `keywords` for the palette. It becomes a
tab, not a menu entry. `lib/navigation.test.ts` fails when a page has no place.

## Accessibility checklist for a change

- Reachable and operable by keyboard; focus visible (global `:focus-visible` outline).
- Icon-only controls have `aria-label`; decorative icons are not announced.
- Text contrast ≥ 4.5:1 against its surface in both themes (tokens are tuned for this;
  check any new tint).
- Touch targets ≥ 32px, primary ones ≥ 36px.
- Usable at 360px without horizontal scrolling; long IDs use `break-all` or `truncate`.
