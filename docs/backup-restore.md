# SQLite save and restore (Litestream + DigitalOcean Spaces)

Stellar Cartography stores map metadata, Cycle 8 distance observations, and solved coordinates in a SQLite file. DigitalOcean App Platform container filesystems are ephemeral, so a restart or redeploy would otherwise wipe `/app/data/stellar.db`. [Litestream](https://litestream.io/) continuously replicates that database to the existing Spaces bucket `epoch-intel-backups` and restores it automatically when a new container boots.

The App Platform service `vultur-api` runs the `Dockerfile` in this repository and serves `/v1/public/cartography` on port `3000`. Spaces is S3-compatible; the usual regional endpoint looks like `https://nyc3.digitaloceanspaces.com`.

## DigitalOcean App Platform environment variables

Set these on the App Platform component. Mark the access key and secret as encrypted secrets.

| Variable | Example | Purpose |
| --- | --- | --- |
| `DATABASE_URL` | `/app/data/stellar.db` | Live SQLite path (already set in the image) |
| `LITESTREAM_BUCKET` | `epoch-intel-backups` | Spaces bucket name |
| `LITESTREAM_ENDPOINT` | `https://nyc3.digitaloceanspaces.com` | Spaces S3 endpoint |
| `LITESTREAM_REGION` | `nyc3` | Spaces region |
| `LITESTREAM_PATH` | `stellar-cartography` | Key prefix inside the bucket |
| `LITESTREAM_ACCESS_KEY_ID` | Spaces access key | Encrypted secret |
| `LITESTREAM_SECRET_ACCESS_KEY` | Spaces secret | Encrypted secret |
| `IDENT_API_URL` | VULTUR ident API URL | JWT verification for write/admin endpoints |

Litestream is enabled only when **all** of the `LITESTREAM_*` variables above are set. If none are set, the container starts `stellar-cartography` directly so local Docker and development keep working. If only some are set, the entrypoint exits instead of running without replication.

Create a Spaces access key with read/write permission on `epoch-intel-backups`. Do not put the secret values in the image or in git.

## How save works

On boot, if Litestream is configured, the entrypoint starts:

```sh
litestream replicate -config /app/litestream.yml -exec "./stellar-cartography"
```

Litestream watches the SQLite WAL and uploads new transactions to Spaces about once per second. The application opens SQLite with:

- `journal_mode=WAL` (required for Litestream)
- `busy_timeout=5000`
- `synchronous=NORMAL`
- `wal_autocheckpoint=0` so the app leaves checkpointing to Litestream

When App Platform sends `SIGTERM` for a redeploy or shutdown, the server shut downs gracefully and Litestream flushes remaining WAL segments to Spaces before the container exits.

Confirm replication from the component logs: Litestream prints sync activity after writes. You can also list objects under the `LITESTREAM_PATH` prefix in the `epoch-intel-backups` bucket.

## How restore-on-boot works

The image keeps the bootstrap seed at `/app/seed/stellar.db`, not at the live path. That matters because a file already sitting at `/app/data/stellar.db` would make restore skip, and the next replication cycle would overwrite the Spaces replica with stale seed data.

Boot sequence when Litestream is configured:

1. Run `litestream restore -if-replica-exists -if-db-not-exists` into `DATABASE_URL`.
2. If a replica exists in Spaces, that restored file becomes the live database.
3. If no replica exists yet **and** the live file is still absent, copy the seed DB into place.
4. Start `litestream replicate -exec "./stellar-cartography"`.

`-if-replica-exists` lets the first-ever deploy succeed when the bucket is still empty. `-if-db-not-exists` refuses to overwrite a database that is already on disk.

When Litestream is not configured, the entrypoint copies the seed only if the live file is missing, then `exec ./stellar-cartography`.

Build the image after `git lfs pull`. The seed database is stored in Git LFS; a pointer file is not a usable SQLite database. The entrypoint refuses to boot if the seed path is still an LFS pointer.

## Manual restore

Use this after accidental data loss, or to copy production data onto a workstation. Restore to a side path first; Litestream will not overwrite an existing database unless you pass `-force`.

From a machine that has the Litestream binary, the same env vars, and `litestream.yml`:

```sh
export DATABASE_PATH=/app/data/stellar.db
# plus the LITESTREAM_* variables from the table above

# Stop the running app / App Platform component first so nothing writes the live file.

litestream restore \
  -config litestream.yml \
  -o ./stellar-cartography-restored.db \
  "$DATABASE_PATH"
```

Then replace the live database only while the server is stopped:

```sh
mv /app/data/stellar.db /app/data/stellar.db.bak
rm -f /app/data/stellar.db-wal /app/data/stellar.db-shm
mv ./stellar-cartography-restored.db /app/data/stellar.db
```

Delete leftover `-wal` and `-shm` files before starting the server again. Old sidecar files next to a freshly restored database can corrupt it.

On App Platform you cannot keep a restored file across deploys unless it is replicated back to Spaces. After a manual restore, start the service with Litestream configured so the restored database becomes the new replica source. Prefer restoring **into Spaces / letting restore-on-boot run** over copying a file into a running container.

To restore inside a one-off container that uses this image:

```sh
docker run --rm \
  -e DATABASE_URL=/app/data/stellar.db \
  -e LITESTREAM_BUCKET \
  -e LITESTREAM_ENDPOINT \
  -e LITESTREAM_REGION \
  -e LITESTREAM_PATH \
  -e LITESTREAM_ACCESS_KEY_ID \
  -e LITESTREAM_SECRET_ACCESS_KEY \
  --entrypoint litestream \
  stellar-cartography \
  restore -config /app/litestream.yml -o /tmp/stellar-cartography-restored.db /app/data/stellar.db
```

Mount a volume if you need to copy `/tmp/stellar-cartography-restored.db` out.

## Point-in-time recovery

Litestream can restore to a timestamp or transaction ID, subject to retained history. List restore points, then restore:

```sh
export DATABASE_PATH=/app/data/stellar.db

litestream ltx -config litestream.yml -level all "$DATABASE_PATH"

# Preview the plan without writing a file
litestream restore \
  -config litestream.yml \
  -dry-run \
  -timestamp 2026-12-22T18:00:00Z \
  -o ./stellar-cartography-pitr.db \
  "$DATABASE_PATH"

litestream restore \
  -config litestream.yml \
  -timestamp 2026-12-22T18:00:00Z \
  -o ./stellar-cartography-pitr.db \
  "$DATABASE_PATH"
```

Restore by transaction ID with `-txid` instead of `-timestamp`. Confirm a candidate with `-dry-run` first: restore can only land on LTX file boundaries that still exist in the replica.

Default Litestream retention keeps fine-grained history for a limited window (L0 files for minutes, snapshots for about a day unless you change `litestream.yml`). For a longer recovery window, raise retention in `litestream.yml` and keep enough history in the Spaces bucket.

After a PITR restore, swap the file in as described above and start the service so Litestream replicates the recovered database forward.
