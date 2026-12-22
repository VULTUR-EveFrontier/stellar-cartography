# Trusted scouts (single-account confirmation)

Cycle 8 distances are normally confirmed only when two distinct accounts agree within 0.1 ly. A **trusted scout** can confirm a pairwise distance alone so a single reliable mapper can grow the map.

## Who counts as trusted

A JWT subject / eth address is trusted when any of these match, after trim and lowercase normalization:

1. A row in the `trusted_scouts` SQLite table
2. An entry in the optional `TRUSTED_SCOUTS` environment variable (comma-separated)
3. The VULTUR SSO permission `stellar-cartography:distances:trusted`

On ingest, a successful SSO permission check records the subject in `trusted_scouts` so later solves still treat that scout as trusted. `seed_from_json` never deletes `trusted_scouts`.

## Consensus precedence

For each canonical pair `(A, B)`:

1. Each account contributes the median of its own readings.
2. **Conflict** if two trusted scouts disagree by more than 0.1 ly.
3. **Conflict** if a trusted scout disagrees by more than 0.1 ly with a cluster of two or more agreeing accounts.
4. **Confirmed** if at least one trusted scout submitted the pair and there is no conflict. A lone untrusted outlier is ignored and cannot block the trusted reading.
5. Otherwise **confirmed** if two or more distinct accounts agree within 0.1 ly and no account-level disagreement exceeds 0.1 ly.
6. Otherwise **unconfirmed**, including a lone untrusted reading.

When a trusted scout confirms a pair, the stored distance is the median of trusted readings.

## Admin API

These routes require a VULTUR SSO JWT with `is_admin=true`:

- `GET /distances/trusted-scouts` — list DB scouts and env-configured subjects
- `POST /distances/trusted-scouts` — `{ "subject": "0x…", "label": "optional" }`
- `DELETE /distances/trusted-scouts/{subject}` — remove a database row (env entries stay until the env var changes)

Adding or removing a trusted scout immediately queues a solve so previously unconfirmed scout readings can promote to `confirmed` and place stars.
