# The documentation style guide

This page sets the rules for every user page: its type, its template, its sentences, its words,
its callouts and its diagrams. Read it before you write or change a page, whether you are a
person or an agent.

## Scope

The rules apply to these user pages:

- `README.md`, `GOVERNANCE.md` and `SECURITY.md`;
- every page under `docs/`, the recipe pages in `docs/how-to/` included;
- the README files of `handlers/`, `sets/`, `registers/`, `deploy/`, `sdk/python/` and `examples/python/`;
- the generated `OPERATING.md`, and the text it is generated from.

`OPERATING.md` comes from `docs/agents/field-craft.md`, the prose in
`crates/zeta/src/operating_guide.rs`, the doc comments in `crates/zeta-core/src/ops.rs` and the
`notes` of `modes/*.json`. Edit those sources, then regenerate it. Never edit it by hand.

The contributor pages (`AGENTS.md`, `CONTRIBUTING.md`, `ROADMAP.md`) follow the sentence rules.
They are exempt from the word list, because they name plans and acceptance checks.

These files keep their own form and are never restyled:

- `UAT.md`, `TODO.md`, `CHANGELOG.md` and `CODE_OF_CONDUCT.md`;
- `docs/superpowers/` and `docs/research/`, the design history;
- `themes/*/FONTS.md` and `docs/uat/pager-span-watch.md`.

Each topic has one home. Other pages link to that home and do not repeat it.

Every core term has one meaning, given in the [glossary](reference/glossary.md). Use each term
with exactly that meaning. Where an API name has two meanings, qualify it in prose; never rename
it.

## Page types

A page has one type. A how-to that needs a concept links to the concept page, and does not
explain it.

| Type | Folder | Answers | Holds |
|---|---|---|---|
| Tutorial | `docs/tutorials/` | "Teach me" | One guided path from nothing to a result, with what you see at each step |
| How-to | `docs/how-to/` | "How do I…" | The steps for one task, for a reader who knows what they want |
| Reference | `docs/reference/` | "What exactly is…" | Tables and field lists to look things up in; no steps, no history |
| Concept | `docs/concepts/` | "Why, or how does it work" | An explanation, led by a plain summary and a diagram |

The first paragraph of every page says what the page is for, in one or two sentences.

About 5% of the text is plain language for a newcomer. That share is the two-sentence summary at
the top of each concept page. Add an analogy only where a concept resists a plain account, such
as the lease. Never label any text "ELI5". The plain parts are short and exact, never cute.

## Templates

Copy the skeleton for the page's type. Replace each `<…>`, guidance included, with your own text.

### Tutorial

```markdown
# <What you build, as a noun phrase>

<Lead: what you will have at the end, in one or two sentences.>

## What you need

- <A build of zeta, a test recording, a browser.>

## Steps

1. <One instruction, in the imperative.>

   <What you see when it works.>

2. <The next instruction.>

   <What you see.>

## What you did

<Two to four sentences that name what the steps showed.>

## Next

- [<The next page to read>](<relative path>)
```

### How-to

```markdown
# <The task, as a verb phrase>

<Lead: one sentence that names the task.>

## Before you start

- <What must be running or installed. Link to the how-to that does it.>

## Steps

1. <One instruction, in the imperative.>
2. <The next instruction.>

## Check the result

<How you know it worked: the output, the event or the page view.>

## Troubleshooting

<Only for real failures you have seen. A table of symptom, cause and fix.>

## Related

- [<A concept or reference page>](<relative path>)
```

### Reference

```markdown
# <The thing the page lists>

<Lead: one sentence that says what the page lists.>

## <A group of entries>

| Name | Meaning | Values |
|---|---|---|
| `<name>` | <What it is.> | <Range, unit or default.> |
```

### Concept

```markdown
# <The concept, as a noun phrase>

<Plain summary: two sentences a newcomer understands.>

![<What the diagram shows, in one sentence.>](../diagrams/<name>.svg)

## <One part of the explanation>

<Short paragraphs. Use the glossary's terms.>

## Related

- [<A how-to or reference page>](<relative path>)
```

## Sentences

The rules follow ASD-STE100 in part, as "STE-lite". How-to and reference pages follow them
strictly. Concept pages and the tutorial use plain language within the same limits. Code,
tables, headings and link targets are outside the counts.

| Unit | Limit |
|---|---|
| A step (an item of a numbered list) | One instruction, 20 words at most, in the imperative |
| Any other sentence | 25 words at most |
| A paragraph | Six sentences at most, on one topic |

- Use the active voice and the present tense.
- Address the reader as "you" in tutorials and how-tos.
- The agent guide (`docs/agents/field-craft.md`) keeps "the operator" for the person the agent serves.
- The agent cannot follow links. In the agent guide, state a concept in one line instead of linking to it.
- Write "can" for a possibility, "must" for a requirement and "do not" for a prohibition.
- Put one edge case in a sentence. Put several in a table or a "Limits" section.
- Spell in en-GB, as the code does: "optimises", "channeliser", "licence" (the noun).

A long sentence usually holds two facts or a list. Split it, or move the list into a table.

| Instead of | Write |
|---|---|
| "The node retunes the source, and each holder restarts on the new capture under its id, which leaves a short gap in every stream." | "The node retunes the source. Each holder restarts on the new capture window under its id. Every stream has a short gap." |
| "The job is refused if it does not fit." | "The node refuses the job when it does not fit." |

## Words

The lint (`scripts/doc-lint.py`) finds these words in user pages. Each has a replacement.

| Do not write | Write instead |
|---|---|
| `may` | "can" for a possibility or a permission. For an uncertain outcome, name the condition: "If the link is slow, the probe takes a minute." |
| `simply`, `just` | Delete the word. Where `just` means "only", write "only". |
| `easy`, `easily` | Delete the word, or say what makes the task short: "in one operation". |
| `obviously` | Delete the word. If the reader needs the fact, state it. |
| `note that` | Delete the phrase and state the fact. For a hazard, use a callout. |
| `please` | Delete the word and use the imperative. |
| `etc.` | Name the whole list, or write "such as" before a partial list. |
| `plan <number>` | Name the feature. Design history goes to `CHANGELOG.md` and `docs/superpowers/`. |
| `UAT` | The recipe status line. The acceptance detail goes to `UAT.md`. |
| `(my call)` | Delete it. The reason for a design choice stays in its spec. |
| `not run live`, `not verified` | The recipe status line `Verified: test captures only`. |
| `to decide` | Move the open question to `TODO.md`. The page states only what is true now. |

These words have one meaning each. The [glossary](reference/glossary.md) gives it.

| Do not write | Write instead |
|---|---|
| "capture" alone | [capture window](reference/glossary.md#capture-window), [stored capture](reference/glossary.md#stored-capture), [packet file](reference/glossary.md#packet-file) or [test recording](reference/glossary.md#test-recording) |
| "band" for a range wider than one capture window | [span](reference/glossary.md#span) |
| "holder" for a pin | [pin](reference/glossary.md#pin) |
| "row" alone | [mode row](reference/glossary.md#mode-row), or the page's job row |
| "kind" alone | [job kind](reference/glossary.md#job-kind) or [stage kind](reference/glossary.md#stage-kind) |
| "plan" alone | [channel plan](reference/glossary.md#channel-plan), or "design plan" in contributor pages |
| "handler" for a file | [handler file](reference/glossary.md#handler-file) |
| "set" for a view change | "view setting" |
| "radio" for a recording or another node | [source](reference/glossary.md#source) |

The marketing voice is out too: no superlatives, no "blazing", no "powerful".

To keep a banned word on purpose, put an opt-out on the line before it. The opt-out names the
word and gives a reason:

```markdown
<!-- lint: allow may — quoted from the driver's error message -->
```

The lint counts the opt-outs, so keep them rare.

## Callouts

Use GitHub's alert syntax only. Use no other form, such as a bold "Note:" or an emoji.

| Callout | Use it for |
|---|---|
| `> [!NOTE]` | A fact the reader can miss without harm, but should see |
| `> [!TIP]` | A shorter or better way to do the task |
| `> [!WARNING]` | Data or stream loss, or a job restart |
| `> [!CAUTION]` | A legal matter, or a matter of transmitters |

Put two callouts on one screen at most. A page full of callouts hides the one that matters.

```markdown
> [!WARNING]
> `widen` restarts every job that holds the source. Each stream has a short gap.
```

## Diagrams

A concept page shows its diagram directly under the plain summary. Other pages add a diagram
only where a concept needs one.

- Each diagram is an SVG that a script draws. The scripts live in `docs/diagrams/`, beside the shared `style.py`.
- `docs/diagrams/build.py` runs every script. `build.py --check` fails when a checked-in SVG differs from its script's output.
- Draw with the palette in `style.py`: ink `#1b1f24`, paper `#fbfbf9`, teal `#0f766e`, and amber `#b7791f` for planned work.
- The mud map keeps its own hues for local, remote and either.
- Each SVG carries its own `@media (prefers-color-scheme: dark)` rule, so it reads in both GitHub themes.
- Text stays inside its box in the first font of the stack and in each fallback.
- A date stamp names a date and a release, never a commit hash.
- Check each name in a diagram against the code before you draw it.
- Embed the SVG as an image with alt text that says what it shows.

## Recipes

A recipe is a how-to page that names the operations for one setup, in order. It uses the how-to
template, and lives in `docs/how-to/`.

A recipe carries one status line, directly under its title:

```markdown
# Listen to the UHF CB channels

Verified: live radio
```

The status line is `Verified: live radio` or `Verified: test captures only`. The lead follows it.
The acceptance detail goes to `UAT.md`, never to the recipe.

A recipe is not a [set](reference/glossary.md#set). When a recipe starts a set, it links the set
file and names `set_start`.

## Examples

The repository is public. Examples use roles and the demo station:

- Write "the field host" in prose and `field-host` in URLs and paths, never a real host name.
- The demo station is Brisbane Airport (-27.3842, 153.1175, 4 m).
- Never write a frequency, site, distance or bearing that was observed live.

## Checks

Run these before you commit a page:

```bash
python3 -I scripts/doc-lint.py <the pages you changed>
bash scripts/check-doc-links.sh
bash scripts/public-check.sh
```

`check-doc-links.sh` checks every relative link and anchor. `public-check.sh` finds leaks of
private names and secrets.
