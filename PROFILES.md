# Domain profiles — when a boundary earns a crate

The family has two layers. The **surface** (SPEC v1, Part 1 of DESIGN.md) is
domain-free and universal: every CLI gets `auth`, `config`, `self-update`,
`--json`, exit codes. A **domain profile** (SPEC §1.8) is a shared vocabulary
for one domain — canonical command spellings plus DTO shapes — packaged as a
`pk-cli-<domain>` crate. `utility/v1` (`pk-cli-utility`) is the first.

This document is the test for adding the next one. The failure mode it guards
against is speculative abstraction: a crate of DTOs nobody consumes is pure
maintenance; a premature canonical spelling is a migration everyone pays for
twice.

## The bar

A domain earns a profile when **all three** hold:

1. **≥ 2 shipped CLIs share the domain** — not "could share": both already
   expose the same concept under different spellings (the 2026-07 audit found
   `payments list` vs `transactions list` vs `history` for the same idea).
2. **A consumer exists that pays for the variance today.** Some driver, script,
   or agent currently carries per-CLI adapters — utiman's `balance-fields`
   fallback chains were exactly this. The profile is designed *from the
   consumer's needs*, not from the union of provider features.
3. **The shared shape is stable.** The concept means the same thing across
   providers and is not still being discovered. If two CLIs disagree about
   what a field *means* (not just what it's called), the domain isn't ready.

Two CLIs merely being *thematically similar* does not meet the bar. The
question is never "are these both smart-home CLIs?" — it is "who is writing
per-CLI glue today, and which shapes would delete that glue?"

## Current candidates (from the 2026-07-19 family audit)

| Domain | CLIs | Bar check | Verdict |
|---|---|---|---|
| utility portals | fpl, tojfl, lrfl, xfin | 4 CLIs, utiman pays the variance, shapes stable | **`utility/v1` — shipped** |
| smart home | govee, tplc (+ ghome as consumer) | 2 CLIs share devices/rooms; `ghome audit --expect -` now consumes what `govee rooms devices` and `tplc groups devices` emit — the glue it replaced was a hand-kept device→room table | **`smart-home/v1` — first shape `device-rooms/v1` documented** (DESIGN.md §1.8); crate deferred, see "Documented-only profiles" |
| messaging | discord, slck | 2 CLIs share send/read/channels; no cross-CLI consumer; slck pre-spec | watch — bring slck to SPEC v1 first |
| commerce/registry | bl, tgt | item add/list vs product search — shapes overlap thinly | no — (1) is weak: the shared concept is ~one DTO (product/item) |
| trading | alpaca (+ private tooling) | one public CLI | no — (1) fails outright |
| brokerage | schw, etrd, fid, vgd, lnc (+ rhd, alp, m1f, fpp in their own shapes) | (1) five CLIs emit schwab-cli's `brokerage-transaction-list/v1`, `position-list/v1` and `brokerage-account-list/v1` DTOs; (2) tax-cli reads all five through one adapter, and its realized-gains replay needs one representation of a split and an option event; (3) a trade, a split and an expiry mean the same at every broker | **shape agreed for corporate-action rows** (below); the profile itself is not yet written up here |
| social platforms | pixoo (`community`), meta, tiktok, youtube | (1) pixoo shipped `community posts`/`unanswered`/`reply`; the other three were written to one contract their sessions agreed before shipping, so the profile records that agreement instead of reconciling spellings later. (2) `creator-portal` reads all four for one view of posts, counts and comments waiting for an answer, and would otherwise carry four adapters; pixoo-studio's community watcher reads pixoo's. (3) post, account and comment mean the same on every platform; what differs is which counts a platform reports, which the profile carries as `null` | **`social/v1` — crate `pk-cli-social`** (2026-12-09) |

When a "watch" row later meets the bar, the audit that shows it (who is the
consumer, which glue exists) belongs in the PR that adds the profile.

## Brokerage rows for corporate actions

The brokerage CLIs answer `transactions list` with
`brokerage-transaction-list/v1` rows. The shape is schwab-cli's (its
`docs/api.md` defines it; no crate here carries it), and each producer
documents its own rows in its own `docs/api.md`: `date`, `type` (Schwab's
vocabulary: `TRADE`, `RECEIVE_AND_DELIVER`, `DIVIDEND_OR_INTEREST`, …),
`activity_type`, `symbol`, signed `quantity`, `net_amount` (Money),
`account_id`. A consumer that replays trades into tax lots (tax-cli) cannot
see a split or an option expiry in a `TRADE`-only read: a reverse split
leaves the old shares open and the sale after it pairs against them, and an
expired option stays open. So every brokerage CLI that can see these events
posts them as `RECEIVE_AND_DELIVER` rows, told apart by `activity_type`, as
agreed here.

**Rows a consumer did not see before.** The new fields are optional and left
out when the broker does not give them. The rows themselves are new: a
consumer that sums every `RECEIVE_AND_DELIVER` row as a share transfer, or
every `net_amount` as cash, will now see split legs and cash in lieu. A
consumer reads `RECEIVE_AND_DELIVER` by `activity_type` and skips the values
it does not know. Known consumers: tax-cli, which asks for
`RECEIVE_AND_DELIVER` by name per producer (fid first) and lifts an unknown
`activity_type` as a non-trade row.

| `activity_type` | One row per | `symbol` | `quantity` | `net_amount` |
|---|---|---|---|---|
| `split` | leg: the old shares out, the new whole shares in | the leg's ticker; absent only when the broker names the old shares by CUSIP alone | signed: negative out, positive in | not read (a broker may put a valuation here) |
| `cash_in_lieu` | payment for the fractional share | the new ticker | absent or `"0"` | the cash, positive |
| `expiration` | expired contract | the OCC option symbol | the contracts; the sign is not meaningful (the consumer's open lots decide the side) | zero or absent |
| `assignment` / `exercise` | the option leg | the OCC option symbol | the contracts; the sign is not meaningful (assignment closes a written contract, exercise a held one) | zero or absent (the premium was the opening trade) |

| Field | Type | On | |
|---|---|---|---|
| `corporate_action_id` | string, opaque, scoped to the account | `split`, `cash_in_lieu` | the same on every leg of one action and on its cash in lieu |
| `split_ratio` | object `{"new": "<decimal>", "old": "<decimal>"}`, string decimals | `split` | new shares for every `old`, as the broker states it; absent when it states none |
| `cusip` | string, nine characters | `split` | the leg's security, when the broker gives it |
| `option_event` | string: `assignment` \| `exercise` | `TRADE` | marks the share leg an assignment or exercise moved |

- **A forward split** posted as only the added shares is one `split` leg (the
  increase). The consumer derives the ratio from the shares held when
  `split_ratio` is absent.
- **Fractions** follow from the legs: the old shares times the ratio, less
  the whole shares delivered, is the fraction the cash in lieu sold.
- **Legs the consumer cannot place.** A producer fills `symbol` whenever its
  rows or positions name the ticker. With no `corporate_action_id`, the
  consumer groups an account's `split` and `cash_in_lieu` rows by day. A leg
  named only by CUSIP applies to the ticker of the action's other leg; when
  the action has none, or the shares removed are not the shares the
  consumer's lots hold, the consumer names the split as a visible gap
  (tax-cli: `realized_splits`), never skips it or guesses.
- **The shares an assignment or exercise moves** are the same day's `TRADE`
  row for the underlying, carrying `option_event`. The consumer joins it to
  the option leg by account, day and underlying: the leg moving 100 shares a
  contract, else the day's only candidate. When several candidates remain
  (two series assigned on one day, a partial assignment), it joins none:
  each option leg then closes at its own cash and each share leg stays a
  plain trade, which the consumer reports, never a pick. A link field naming
  the contract on the share leg would settle those days; no broker CLI gives
  one yet, so the field is open.
- **Adjusted option contracts.** A split that re-keys an open option (a new
  root such as `XYZ1`, a non-100 deliverable) needs its own row; no broker CLI
  posts one yet, and the shape is open.
- **A broker whose rows show none of this** records the gap in the
  consumer's docs (tax-cli `docs/integrations/cli-gaps.md`, "Corporate
  actions and option events") rather than guessing from descriptions.

Producers: fidelity-cli (`fid`, from fidelity-cli#5). Consumer: tax-cli's
realized-gains replay (`tax estimate`, `realized.splits`).

## Documented-only profiles

Meeting the bar earns a *profile* — a documented id, spellings and shapes —
not automatically a crate. The crate is worth its maintenance when Rust code
on both sides imports the type: a producer building the DTO and a consumer
deserializing it. When the shape only ever crosses a process boundary as JSON
(one CLI's `--json` piped into another's `--expect -`), a struct in
`pk-cli-<domain>` would have zero `use` sites — the "DTOs nobody consumes"
failure above, with a crate's worth of release overhead attached. Such a
profile lives in DESIGN.md §1.8 with its shape spelled out field by field
(required/optional, the join rule a consumer applies), declares itself in
`info.profiles` like any other, and tracks adopters in `conformance.md`. It
graduates to a crate when a second shape lands or a Rust consumer needs the
type. `smart-home/v1` (`device-rooms/v1`) is the first.

## Design rules for a new profile

- **Name**: profile id `<domain>/v1`, crate `pk-cli-<domain>`. Singular,
  lower-kebab. The id is a contract string — it never changes; revisions bump
  the version (`<domain>/v2`), and a CLI may declare several.
- **Consumer-first**: start from what the driver/agent needs to render or
  decide, not from what providers expose. Every DTO field must have a consumer;
  provider extras stay provider-shaped (fpl's `usage appliances` is fine
  outside the profile).
- **Shapes follow §1.4**: schema-tagged (`<name>/v1`), snake_case, `Money` for
  money (never floats, never bare cents), ISO dates, omit-if-none. Quantities
  are numbers with an explicit `unit`.
- **Lists** emit `Paged<T>` (`<record>-list/v1`, records under `items`) and
  take `RangeArgs` (`--limit`/`--since`/`--until`). No new pagination flags.
  A list that may be incomplete carries `warnings` (`Paged::warn`), never only
  a stderr note.
- **Spellings**: noun-verb, plural nouns, `list|get` verbs, `ls` alias. When
  existing CLIs disagree, pick the spelling closest to the majority and keep
  old spellings as aliases for one major version (SPEC §1.2 rule).
- **Mutations** in a profile keep the §1.3 confirmation rules; if a mutation
  spends real money or is otherwise driver-unsafe, the profile must also
  define the safe hand-off verb (`pay open` is the model).
- **Declaration**: conforming CLIs add the id to `info.profiles` via
  `CliInfo::with_profiles`. Drivers must treat a missing `profiles` field as
  "no profiles", never as an error.
- **A profile is not a framework**: no traits that force an implementation,
  no provider client code, no async/runtime opinions. DTOs, arg structs,
  spellings, rendering helpers — nothing else.

## Process checklist

1. Show the bar is met (the three conditions, with the consumer named).
2. Write the profile section in DESIGN.md §1.8: command table + DTO list.
3. Add the `pk-cli-<domain>` crate: DTOs + shape tests (schema tag, omit-none)
   — when Rust code will import the type; otherwise spell the shape out in
   DESIGN.md field by field ("Documented-only profiles" above).
4. Wire a demonstration into `example-cli` if it's the family's first profile
   of its kind, or into the closest real CLI otherwise.
5. Add a profile column/row to `conformance.md`; migrating CLIs track there.
6. CHANGELOG + minor version bump (adding a profile is additive).
7. Migrate the consumer (e.g. utiman fast path) in the same release window —
   a profile with no consumer migration shipped is a red flag for (2).
   **"Release window", not "same commit":** the consumers live in separate
   repos that pin `cli-common` by git tag, so they physically cannot adopt the
   new crate until the version is tagged, which is *after* the profile PR
   merges. The window therefore spans the tag plus the immediate follow-on
   adoption PRs, and `utility/v1` shipped exactly this way (tojfl/xfin/fpl
   adopted across v0.3.0–v0.7.0, not in the introducing PR). What is *not*
   allowed is silence: the introducing PR must (a) demonstrate the profile in
   `example-cli` (step 4), and (b) land a linked tracking issue enumerating the
   consumer migrations, with `conformance.md` marking each `planned`. A profile
   whose consumers are merely *asserted* — no demo, no tracked plan — still
   fails (2).

## Non-goals

- Cross-language ports of profile crates. The *contract* (spellings, DTO
  shapes, exit codes) is language-neutral and documented here; Go/JS CLIs
  implement it against their own shared libraries.
- Profiles for single-CLI domains, however large the CLI (pup's 51 product
  groups stay pup's).
- A shared "everything" DTO crate. Shapes live with their domain; the moment a
  DTO is generic to all CLIs it belongs in `pk-cli-core`, not a profile.
