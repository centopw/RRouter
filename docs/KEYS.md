# Keys, limits and teams

A gateway key is a credential plus the limits an operator needs.

| Limit | Effect |
| --- | --- |
| `rpm` | requests per minute, sliding window; over limit `429 rate_limited` + `Retry-After` |
| `tpm` | tokens per minute from the last 60 s; `429 rate_limited` |
| `budget_tokens` | token budget per `budget_window`; `429 budget_exhausted` |
| `budget_micros` | spend budget in micro-USD, priced from the model catalog |
| `allowed_models` | exact refs or `provider/*` globs; otherwise `403 model_not_allowed` |
| `expires_at` | after that moment `403 api_key_expired` |
| `guardrails` | prompt cap, blocked phrases, output scan, PII redaction |
| `owner_user_id` | the person the key belongs to; user-targeted model-group grants match it |

Spend is read from the usage table, not a drifting counter. The API Keys page edits limits,
renames keys, maps models and shows spend. Keys are stored as SHA-256 hashes; plaintext is
shown once.

A team can carry its own `allowed_models` (same exact refs, `provider/*` globs and bare ids).
Every key in the team must satisfy both lists, so the effective set is team ∩ key; a model
the team refuses is `403 team_model_not_allowed`, a key refusal stays `403
model_not_allowed`. `null` means "no team restriction"; an empty array denies every model
([ADR 0097](decisions/0097-curation.md)).

During setup, save the client key before continuing to the first request. The test sends
a short chat completion using that key. If you run the example from a separate client,
the wizard checks the usage log for a successful inference on the same key. In Quick
start, a pasted key fills the copied configuration while its on-screen preview masks
the key.

Model groups can be granted to a team, a key or a user, or left open to everyone. A key's
team and `owner_user_id` are both identities for those grants, so a team grant covers its
keys and a user grant covers keys created by that user.

## Teams

A team carries token and USD budgets over a lifetime or daily/weekly/monthly window. A key
belonging to a team spends the team's allowance; an exhausted team answers
`429 team_budget_exhausted` before dispatch. Usage rows record the team, so usage reads
attribute spend per team without a join. There is deliberately no prepaid credit balance
([ADR 0001](decisions/0001-no-prepaid-credits.md)).

## Guardrails

Input checks run before planning (system prompt plus message text); output checks inspect the
response, and a streamed hit is cut with one error frame. Blocks answer `403` with
`prompt_too_long`, `guardrail_blocked` or `output_blocked`.

PII redaction is opt-in per key. Emails, phone numbers, cards and credential-shaped strings
become `[email]`/`[phone]`/`[card]`/`[secret]` in prompts, non-streaming responses and
streamed text. Streams hold at most 512 bytes so a value split across deltas is caught; a
longer value can straddle an emission cut. Tool-call arguments and opaque payloads are not
rewritten.

See [Guardrails](GUARDRAILS.md) for the full policy semantics.
