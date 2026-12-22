#!/bin/sh
# Restore the SQLite database from Litestream (when configured), seed only when
# no replica exists, then start stellar-cartography. When Litestream env vars are
# set, the server runs under `litestream replicate -exec` so SIGTERM flushes the
# final WAL segments to DigitalOcean Spaces.
set -eu

LITESTREAM_BIN="${LITESTREAM_BIN:-litestream}"
LITESTREAM_CONFIG="${LITESTREAM_CONFIG:-/app/litestream.yml}"
STELLAR_CARTOGRAPHY_BIN="${STELLAR_CARTOGRAPHY_BIN:-./stellar-cartography}"
SEED_DB_PATH="${SEED_DB_PATH:-/app/seed/stellar.db}"
DATABASE_URL="${DATABASE_URL:-/app/data/stellar.db}"

log() {
    printf '%s\n' "$*"
}

die() {
    printf '%s\n' "$*" >&2
    exit 1
}

# Convert DATABASE_URL values such as sqlite:///app/data/stellar.db or a
# bare filesystem path into the path Litestream and seed/restore operate on.
sqlite_fs_path() {
    url="$1"
    case "$url" in
        sqlite:///*)
            printf '%s\n' "/${url#sqlite:///}"
            ;;
        sqlite://*)
            printf '%s\n' "${url#sqlite://}"
            ;;
        sqlite:*)
            printf '%s\n' "${url#sqlite:}"
            ;;
        *)
            printf '%s\n' "$url"
            ;;
    esac
}

is_lfs_pointer() {
    file="$1"
    [ -f "$file" ] || return 1
    # Git LFS pointer files are small text stubs, not SQLite databases.
    if [ "$(wc -c < "$file")" -lt 200 ] && grep -q 'git-lfs.github.com' "$file" 2>/dev/null; then
        return 0
    fi
    return 1
}

required_litestream_vars="LITESTREAM_BUCKET LITESTREAM_ENDPOINT LITESTREAM_REGION LITESTREAM_PATH LITESTREAM_ACCESS_KEY_ID LITESTREAM_SECRET_ACCESS_KEY"

litestream_any_set=0
litestream_missing=""
for var in $required_litestream_vars; do
    eval "value=\${$var:-}"
    if [ -n "$value" ]; then
        litestream_any_set=1
    else
        litestream_missing="${litestream_missing} ${var}"
    fi
done

if [ "$litestream_any_set" -eq 1 ] && [ -n "$litestream_missing" ]; then
    die "Litestream is partially configured; missing:${litestream_missing}"
fi

DB_PATH="$(sqlite_fs_path "$DATABASE_URL")"
# Strip trailing query parameters if a sqlite URL included them.
DB_PATH="${DB_PATH%%\?*}"
export DATABASE_PATH="$DB_PATH"

db_dir="$(dirname "$DB_PATH")"
mkdir -p "$db_dir"

if is_lfs_pointer "$SEED_DB_PATH"; then
    die "Seed database at ${SEED_DB_PATH} is a Git LFS pointer. Run git lfs pull before building the image."
fi

copy_seed_if_needed() {
    if [ -f "$DB_PATH" ]; then
        log "Database already present at ${DB_PATH}; skipping seed copy"
        return 0
    fi
    if [ ! -f "$SEED_DB_PATH" ]; then
        log "No replica restore and no seed database at ${SEED_DB_PATH}; stellar-cartography will create a fresh database"
        return 0
    fi
    log "No replica found; copying seed database from ${SEED_DB_PATH} to ${DB_PATH}"
    cp "$SEED_DB_PATH" "$DB_PATH"
    if [ -f "${SEED_DB_PATH}-wal" ]; then
        cp "${SEED_DB_PATH}-wal" "${DB_PATH}-wal"
    fi
    if [ -f "${SEED_DB_PATH}-shm" ]; then
        cp "${SEED_DB_PATH}-shm" "${DB_PATH}-shm"
    fi
}

if [ "$litestream_any_set" -eq 1 ]; then
    log "Litestream configured; restoring ${DB_PATH} from replica if one exists"
    # -if-replica-exists: succeed when Spaces has no backup yet (first boot).
    # -if-db-not-exists: never overwrite a database that is already on disk.
    # Do not bake the seed DB at DATABASE_URL: a pre-existing file would skip
    # restore and Litestream would then replace the live replica with stale data.
    "$LITESTREAM_BIN" restore \
        -config "$LITESTREAM_CONFIG" \
        -if-replica-exists \
        -if-db-not-exists \
        "$DB_PATH"
    copy_seed_if_needed
    log "Starting stellar-cartography under litestream replicate"
    exec "$LITESTREAM_BIN" replicate -config "$LITESTREAM_CONFIG" -exec "$STELLAR_CARTOGRAPHY_BIN"
fi

log "Litestream env vars are not set; starting stellar-cartography without replication"
copy_seed_if_needed
exec "$STELLAR_CARTOGRAPHY_BIN"
