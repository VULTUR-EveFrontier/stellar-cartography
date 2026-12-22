use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn entrypoint() -> PathBuf {
    repo_root().join("scripts/docker-entrypoint.sh")
}

fn write_executable(path: &Path, contents: &str) {
    let mut file = fs::File::create(path).expect("create executable");
    file.write_all(contents.as_bytes())
        .expect("write executable");
    let mut perms = fs::metadata(path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod");
}

struct Harness {
    dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("data")).unwrap();
        fs::create_dir_all(dir.path().join("seed")).unwrap();
        fs::write(dir.path().join("seed/stellar.db"), b"SEED_DATA").unwrap();
        fs::write(dir.path().join("litestream.yml"), b"dbs: []\n").unwrap();

        write_executable(
            &dir.path().join("stellar-cartography"),
            r#"#!/bin/sh
set -eu
marker="${TEST_MARKER:?}"
db="${DATABASE_PATH:-}"
{
  echo "started"
  if [ -n "$db" ] && [ -f "$db" ]; then
    echo "db=$(cat "$db")"
  else
    echo "db=missing"
  fi
} > "$marker"
"#,
        );

        write_executable(
            &dir.path().join("litestream"),
            r#"#!/bin/sh
set -eu
log="${LITESTREAM_LOG:?}"
printf '%s\n' "$*" >> "$log"

cmd="${1:-}"
shift || true

db=""
output=""
prev=""
exec_cmd=""
if_replica_exists=0
if_db_not_exists=0

for arg in "$@"; do
  case "$prev" in
    -o) output="$arg" ;;
    -exec) exec_cmd="$arg" ;;
    -config) ;;
  esac
  case "$arg" in
    -if-replica-exists) if_replica_exists=1 ;;
    -if-db-not-exists) if_db_not_exists=1 ;;
  esac
  case "$arg" in
    -*) ;;
    *)
      if [ "$prev" != "-o" ] && [ "$prev" != "-exec" ] && [ "$prev" != "-config" ]; then
        db="$arg"
      fi
      ;;
  esac
  prev="$arg"
done

target="${output:-$db}"

if [ "$cmd" = "restore" ]; then
  if [ "$if_db_not_exists" -eq 1 ] && [ -n "$target" ] && [ -f "$target" ]; then
    exit 0
  fi
  if [ "${MOCK_REPLICA_EXISTS:-0}" != "1" ]; then
    if [ "$if_replica_exists" -eq 1 ]; then
      exit 0
    fi
    echo "no matching backups found" >&2
    exit 1
  fi
  mkdir -p "$(dirname "$target")"
  printf '%s\n' "RESTORED_FROM_REPLICA" > "$target"
  exit 0
fi

if [ "$cmd" = "replicate" ]; then
  if [ -n "$exec_cmd" ]; then
    exec $exec_cmd
  fi
  exit 0
fi

echo "unexpected litestream command: $cmd" >&2
exit 1
"#,
        );

        Self { dir }
    }

    fn db_path(&self) -> PathBuf {
        self.dir.path().join("data/stellar.db")
    }

    fn seed_path(&self) -> PathBuf {
        self.dir.path().join("seed/stellar.db")
    }

    fn marker_path(&self) -> PathBuf {
        self.dir.path().join("started.txt")
    }

    fn litestream_log(&self) -> PathBuf {
        self.dir.path().join("litestream.log")
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("sh");
        cmd.arg(entrypoint())
            .current_dir(self.dir.path())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("DATABASE_URL", self.db_path())
            .env("DATABASE_PATH", self.db_path())
            .env("SEED_DB_PATH", self.seed_path())
            .env("LITESTREAM_CONFIG", self.dir.path().join("litestream.yml"))
            .env("LITESTREAM_BIN", self.dir.path().join("litestream"))
            .env("STELLAR_CARTOGRAPHY_BIN", self.dir.path().join("stellar-cartography"))
            .env("TEST_MARKER", self.marker_path())
            .env("LITESTREAM_LOG", self.litestream_log());
        cmd
    }

    fn enable_litestream(cmd: &mut Command) {
        cmd.env("LITESTREAM_BUCKET", "epoch-intel-backups")
            .env("LITESTREAM_ENDPOINT", "https://nyc3.digitaloceanspaces.com")
            .env("LITESTREAM_REGION", "nyc3")
            .env("LITESTREAM_PATH", "stellar-cartography")
            .env("LITESTREAM_ACCESS_KEY_ID", "test-key")
            .env("LITESTREAM_SECRET_ACCESS_KEY", "test-secret");
    }

    fn run(&self, cmd: &mut Command) -> std::process::Output {
        cmd.output().expect("run entrypoint")
    }

    fn started_db_contents(&self) -> String {
        fs::read_to_string(self.marker_path()).expect("server should have started")
    }
}

#[test]
fn local_mode_seeds_when_live_db_is_absent() {
    let harness = Harness::new();
    let output = harness.run(&mut harness.command());
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(harness.db_path()).unwrap(), b"SEED_DATA");
    let started = harness.started_db_contents();
    assert!(started.contains("db=SEED_DATA"), "{started}");
    assert!(!harness.litestream_log().exists());
}

#[test]
fn local_mode_does_not_overwrite_existing_live_db() {
    let harness = Harness::new();
    fs::write(harness.db_path(), b"LIVE_DATA").unwrap();
    let output = harness.run(&mut harness.command());
    assert!(output.status.success());
    assert_eq!(fs::read(harness.db_path()).unwrap(), b"LIVE_DATA");
}

#[test]
fn restore_from_replica_beats_seed_database() {
    let harness = Harness::new();
    let mut cmd = harness.command();
    Harness::enable_litestream(&mut cmd);
    cmd.env("MOCK_REPLICA_EXISTS", "1");

    let output = harness.run(&mut cmd);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let live = fs::read_to_string(harness.db_path()).unwrap();
    assert_eq!(live.trim(), "RESTORED_FROM_REPLICA");
    let log = fs::read_to_string(harness.litestream_log()).unwrap();
    assert!(log.contains("restore"), "{log}");
    assert!(log.contains("-if-replica-exists"), "{log}");
    assert!(log.contains("-if-db-not-exists"), "{log}");
    assert!(log.contains("replicate"), "{log}");
    assert!(log.contains("-exec"), "{log}");
}

#[test]
fn seeds_only_when_replica_and_live_db_are_absent() {
    let harness = Harness::new();
    let mut cmd = harness.command();
    Harness::enable_litestream(&mut cmd);
    cmd.env("MOCK_REPLICA_EXISTS", "0");

    let output = harness.run(&mut cmd);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(fs::read(harness.db_path()).unwrap(), b"SEED_DATA");
}

#[test]
fn existing_live_db_is_not_replaced_by_replica_or_seed() {
    let harness = Harness::new();
    fs::write(harness.db_path(), b"LIVE_DATA").unwrap();
    let mut cmd = harness.command();
    Harness::enable_litestream(&mut cmd);
    cmd.env("MOCK_REPLICA_EXISTS", "1");

    let output = harness.run(&mut cmd);
    assert!(output.status.success());
    assert_eq!(fs::read(harness.db_path()).unwrap(), b"LIVE_DATA");
}

#[test]
fn partial_litestream_config_fails_closed() {
    let harness = Harness::new();
    let mut cmd = harness.command();
    cmd.env("LITESTREAM_BUCKET", "epoch-intel-backups");

    let output = harness.run(&mut cmd);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("partially configured"), "{stderr}");
    assert!(!harness.marker_path().exists());
}

#[test]
fn sqlite_database_url_is_resolved_to_a_filesystem_path() {
    let harness = Harness::new();
    let mut cmd = harness.command();
    cmd.env("DATABASE_URL", format!("sqlite:{}", harness.db_path().display()));

    let output = harness.run(&mut cmd);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(fs::read(harness.db_path()).unwrap(), b"SEED_DATA");
}

#[test]
fn git_lfs_pointer_seed_is_rejected() {
    let harness = Harness::new();
    fs::write(
        harness.seed_path(),
        b"version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 1\n",
    )
    .unwrap();
    let output = harness.run(&mut harness.command());
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Git LFS pointer"), "{stderr}");
}

#[test]
fn dockerfile_keeps_seed_off_the_live_database_path() {
    let dockerfile = fs::read_to_string(repo_root().join("Dockerfile")).unwrap();
    assert!(dockerfile.contains("COPY data/stellar.db /app/seed/stellar.db"));
    assert!(!dockerfile.contains("COPY data/stellar.db data/stellar.db"));
    assert!(dockerfile.contains("LITESTREAM_VERSION=0.5.21"));
    assert!(dockerfile.contains("LITESTREAM_SHA256=c6bf22d41d4d33a1b7bdcab72babba74f412d20b3404ac4079dd32902c914cb6"));
    assert!(dockerfile.contains("ENTRYPOINT [\"/app/docker-entrypoint.sh\"]"));
}
