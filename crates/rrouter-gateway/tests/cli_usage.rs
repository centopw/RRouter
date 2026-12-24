use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("rrouter-cli-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn run(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rrouter"));
    command.env_clear().args(args);
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("run rrouter")
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("the binary exited")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn seed_database(data: &Path) {
    let store =
        rrouter_store::Store::open(&data.join("rrouter.db"), None).expect("seed a database");
    drop(store);
}

fn seed_users(data: &Path, emails: &[&str]) {
    let store =
        rrouter_store::Store::open(&data.join("rrouter.db"), None).expect("open the database");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    for email in emails {
        runtime
            .block_on(store.create_user(
                "Test",
                email,
                "password-hash",
                rrouter_store::UserRole::Admin,
                false,
            ))
            .expect("create a user");
    }
}

#[test]
fn an_unknown_argument_is_refused_instead_of_starting_the_server() {
    let data = TempDir::new("unknown-arg");
    let output = run(
        &["bogus"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("\"bogus\""), "{message}");
    assert!(message.contains("rrouter --help"), "{message}");
    assert!(
        !data.path().join("rrouter.db").exists(),
        "no server may start for an unknown argument"
    );
}

#[test]
fn a_flag_without_its_value_is_refused() {
    let output = run(&["--port"], &[]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("\"--port\""),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_server_flag_names_the_environment_variable_to_use_instead() {
    for (flag, expected) in [
        ("--port", "RROUTER_PORT=8080 rrouter"),
        ("--port=8080", "RROUTER_PORT=8080 rrouter"),
        (
            "--data-dir=/srv/rrouter",
            "RROUTER_DATA_DIR=/var/lib/rrouter rrouter",
        ),
    ] {
        let output = run(&[flag], &[]);
        assert_eq!(code(&output), 2, "{flag}: {}", stderr(&output));
        let message = stderr(&output);
        assert!(message.contains("unknown argument"), "{flag}: {message}");
        assert!(
            message.contains("settings are environment variables"),
            "{flag}: {message}"
        );
        assert!(message.contains(expected), "{flag}: {message}");
    }
    let plain = stderr(&run(&["bogus"], &[]));
    assert!(
        !plain.contains("settings are environment variables"),
        "{plain}"
    );
}

#[test]
fn help_word_prints_the_help() {
    let output = run(&["help"], &[]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), stdout(&run(&["--help"], &[])));
}

#[test]
fn help_names_the_default_startup_the_address_the_data_dir_and_the_docs() {
    let output = run(&["--help"], &[]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let help = stdout(&output);
    assert!(!help.is_empty(), "help must not be empty");
    assert!(help.contains("start the server (no arguments)"), "{help}");
    assert!(help.contains("http://127.0.0.1:20128"), "{help}");
    assert!(help.contains("default ./data"), "{help}");
    assert!(help.contains("RROUTER_HOST"), "{help}");
    assert!(help.contains("RROUTER_PORT"), "{help}");
    assert!(help.contains("RROUTER_DATA_DIR"), "{help}");
    assert!(help.contains("docs/CONFIG.md"), "{help}");
    assert!(help.contains("admin free-mode import <file>"), "{help}");
    assert!(
        help.lines().all(|line| line.len() <= 88),
        "the help must stay readable in a terminal: {help}"
    );
}

#[test]
fn version_still_prints_one_line() {
    let output = run(&["--version"], &[]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.starts_with("rrouter "), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
}

#[test]
fn admin_without_a_subcommand_says_so_and_prints_the_commands() {
    let data = TempDir::new("admin-empty");
    let output = run(
        &["admin"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("admin needs a subcommand"), "{message}");
    assert!(message.contains("show-setup-code"), "{message}");
    assert!(
        !data.path().join("rrouter.db").exists(),
        "a usage error must not open the database"
    );
}

#[test]
fn admin_names_an_unknown_subcommand() {
    let output = run(&["admin", "bogus"], &[]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("unknown admin subcommand"), "{message}");
    assert!(message.contains("\"bogus\""), "{message}");
    assert!(message.contains("rrouter admin --help"), "{message}");
}

#[test]
fn admin_names_the_missing_part_of_a_known_command() {
    let output = run(&["admin", "free-mode"], &[]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("free-mode"), "{message}");
    assert!(message.contains("import <file>"), "{message}");

    let output = run(&["admin", "free-mode", "import"], &[]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("free-mode import needs a file path"),
        "{}",
        stderr(&output)
    );

    let output = run(&["admin", "reset-password"], &[]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("reset-password needs an email address"),
        "{}",
        stderr(&output)
    );

    let output = run(&["admin", "free-mode", "show", "extra"], &[]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("free-mode show takes no arguments"),
        "{}",
        stderr(&output)
    );

    let output = run(&["admin", "free-mode", "import", "a", "b"], &[]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("free-mode import takes exactly one file path"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn admin_help_prints_the_command_list() {
    let output = run(&["admin", "--help"], &[]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("migrate-to-postgres"), "{text}");
    assert!(text.contains("reset-password <email>"), "{text}");
}

#[test]
fn reset_password_for_an_unknown_email_lists_the_accounts_that_exist() {
    let data = TempDir::new("reset-unknown");
    seed_users(data.path(), &["owner@example.test", "ops@example.test"]);
    let output = run(
        &["admin", "reset-password", "nobody@example.test"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(
        message.contains("no user with email nobody@example.test"),
        "{message}"
    );
    assert!(message.contains("  owner@example.test"), "{message}");
    assert!(message.contains("  ops@example.test"), "{message}");
    assert!(message.contains("run this command again"), "{message}");
}

#[test]
fn reset_password_lists_at_most_ten_accounts() {
    let data = TempDir::new("reset-many");
    let emails: Vec<String> = (0..12).map(|i| format!("user{i}@example.test")).collect();
    let borrowed: Vec<&str> = emails.iter().map(String::as_str).collect();
    seed_users(data.path(), &borrowed);
    let output = run(
        &["admin", "reset-password", "nobody@example.test"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("and 2 more"), "{message}");
    assert!(!message.contains("user10@example.test"), "{message}");
}

#[test]
fn reset_password_on_a_fresh_instance_points_at_the_setup_code() {
    let data = TempDir::new("reset-fresh");
    seed_database(data.path());
    let output = run(
        &["admin", "reset-password", "nobody@example.test"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("no accounts yet"), "{message}");
    assert!(message.contains("setup code"), "{message}");
}

#[test]
fn show_setup_code_names_the_way_in_when_a_user_exists() {
    let data = TempDir::new("setup-taken");
    seed_users(data.path(), &["owner@example.test"]);
    let output = run(
        &["admin", "show-setup-code"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("already has a user"), "{message}");
    assert!(
        message.contains("rrouter admin reset-password <email>"),
        "{message}"
    );
}

#[test]
fn show_setup_code_reports_a_database_it_cannot_read() {
    let data = TempDir::new("setup-broken");
    seed_database(data.path());
    let conn =
        rusqlite::Connection::open(data.path().join("rrouter.db")).expect("open the database");
    conn.execute_batch("DROP TABLE users")
        .expect("break the table");
    drop(conn);
    let output = run(
        &["admin", "show-setup-code"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(
        message.contains("cannot tell whether this instance has a user"),
        "{message}"
    );
    assert!(message.contains("no such table"), "{message}");
}

#[test]
fn backup_names_the_master_key_file_to_carry_with_it() {
    let data = TempDir::new("backup-key-file");
    seed_database(data.path());
    let backup = data.path().join("snapshot.db");
    let output = run(
        &["admin", "backup", backup.to_str().unwrap()],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains(&format!("Backup written to {}", backup.display())),
        "{}",
        stdout(&output)
    );
    let message = stderr(&output);
    assert!(message.contains("master.key"), "{message}");
    assert!(
        message.contains(&data.path().display().to_string()),
        "{message}"
    );
    assert!(message.contains("DEPLOY.md#4-backups"), "{message}");
    let key = std::fs::read(data.path().join("master.key")).expect("the key file");
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    assert!(!message.contains(&hex), "the key value must never print");
    assert!(
        !stdout(&output).contains(&hex),
        "the key value must never print"
    );
}

#[test]
fn backup_with_the_key_variable_names_it_and_never_prints_its_value() {
    let data = TempDir::new("backup-env-key");
    seed_database(data.path());
    let key = "a1".repeat(32);
    let backup = data.path().join("snapshot.db");
    let output = run(
        &["admin", "backup", backup.to_str().unwrap()],
        &[
            ("RROUTER_DATA_DIR", data.path().to_str().unwrap()),
            ("RROUTER_MASTER_KEY", key.as_str()),
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("RROUTER_MASTER_KEY"), "{message}");
    assert!(message.contains("keep the value"), "{message}");
    assert!(!message.contains(&key), "the key value must never print");
    assert!(
        !stdout(&output).contains(&key),
        "the key value must never print"
    );
}

#[test]
fn a_postgres_open_failure_names_the_database_and_never_the_password() {
    let data = TempDir::new("postgres-down");
    let key = "0".repeat(64);
    let envs = [
        ("RROUTER_DATA_DIR", data.path().to_str().unwrap()),
        ("RROUTER_STORE_BACKEND", "postgres"),
        (
            "RROUTER_DATABASE_URL",
            "postgres://rrouter:hunter2@127.0.0.1:1/rrouter",
        ),
        ("RROUTER_MASTER_KEY", key.as_str()),
    ];
    for args in [&["admin", "show-setup-code"][..], &[][..]] {
        let output = run(args, &envs);
        assert_eq!(code(&output), 1, "{}", stderr(&output));
        let message = stderr(&output);
        assert!(message.contains("cannot reach Postgres"), "{message}");
        assert!(message.contains("RROUTER_DATABASE_URL"), "{message}");
        assert!(
            !message.contains("hunter2"),
            "the URL password must not be printed: {message}"
        );
        assert!(
            !message.contains("rrouter.db"),
            "the sqlite path must not appear on the postgres backend: {message}"
        );
        assert!(!message.contains("RROUTER_DATA_DIR"), "{message}");
    }
}

#[test]
fn a_database_from_a_newer_build_names_the_versions_and_the_way_back() {
    let data = TempDir::new("schema-ahead");
    seed_database(data.path());
    let db = data.path().join("rrouter.db");
    let ahead = rrouter_store::SCHEMA_VERSION + 1;
    {
        let connection = rusqlite::Connection::open(&db).expect("open the seeded database");
        connection
            .execute_batch(&format!(
                "PRAGMA user_version = {ahead}; \
                 UPDATE schema_compat SET oldest_compatible = {ahead}"
            ))
            .expect("an upgrade that recorded this build as too old");
    }
    let envs = [("RROUTER_DATA_DIR", data.path().to_str().unwrap())];
    for args in [&[][..], &["admin", "show-setup-code"][..]] {
        let output = run(args, &envs);
        assert_eq!(code(&output), 1, "{args:?}: {}", stderr(&output));
        let message = stderr(&output);
        assert!(
            message.contains(&format!("schema version {ahead}")),
            "{args:?}: {message}"
        );
        assert!(
            message.contains(&format!(
                "newer than this build supports ({})",
                rrouter_store::SCHEMA_VERSION
            )),
            "{args:?}: {message}"
        );
        assert!(
            message.contains("start that newer rrouter again"),
            "{args:?}: {message}"
        );
        assert!(
            message.contains("restore the backup"),
            "{args:?}: {message}"
        );
        assert!(
            message.contains("DEPLOY.md#53-rollback-and-captured-bodies-schema-v63"),
            "{args:?}: {message}"
        );
        assert!(
            !message.contains("RROUTER_DATA_DIR"),
            "{args:?}: the writable-directory advice must not appear: {message}"
        );
        assert!(
            !message.contains("is writable"),
            "{args:?}: the writable-directory advice must not appear: {message}"
        );
    }
}

#[test]
fn a_database_from_a_newer_build_with_a_compatible_record_is_opened() {
    let data = TempDir::new("schema-compatible");
    seed_database(data.path());
    let db = data.path().join("rrouter.db");
    let ahead = rrouter_store::SCHEMA_VERSION + 1;
    {
        let connection = rusqlite::Connection::open(&db).expect("open the seeded database");
        connection
            .execute_batch(&format!("PRAGMA user_version = {ahead}"))
            .expect("a newer build raised the schema version");
    }
    let backup = data.path().join("copy.db");
    let output = run(
        &["admin", "backup", backup.to_str().unwrap()],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(backup.exists(), "the backup was written");
    assert!(
        !stderr(&output).contains("newer than this build supports"),
        "{}",
        stderr(&output)
    );

    let connection = rusqlite::Connection::open(&db).expect("reopen the database");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, ahead, "opening must not move the version");
    let record: i64 = connection
        .query_row(
            "SELECT oldest_compatible FROM schema_compat WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .expect("record");
    assert_eq!(
        record,
        rrouter_store::SCHEMA_VERSION,
        "opening must not touch the record"
    );
}

#[test]
fn free_mode_import_for_a_missing_file_names_the_argument() {
    let data = TempDir::new("free-mode-missing");
    seed_database(data.path());
    let missing = data.path().join("nope.json");
    let output = run(
        &["admin", "free-mode", "import", missing.to_str().unwrap()],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("nope.json"), "{message}");
    assert!(message.contains("free-mode JSON file"), "{message}");
}

#[test]
fn an_invalid_port_fails_a_probe_the_same_way_it_fails_the_server() {
    let check = run(&["--check-config"], &[("RROUTER_PORT", "")]);
    assert_eq!(code(&check), 1, "{}", stderr(&check));
    let probe = run(&["--ready"], &[("RROUTER_PORT", "")]);
    assert_eq!(code(&probe), 1, "{}", stderr(&probe));
    for output in [&check, &probe] {
        let message = stderr(output);
        assert!(message.contains("RROUTER_PORT=\"\""), "{message}");
        assert!(message.contains("is not a port number"), "{message}");
        assert!(message.contains("0 to 65535"), "{message}");
    }
}

#[test]
fn a_probe_ignores_a_broken_config_file() {
    let port = free_port().to_string();
    let output = run(
        &["--ready"],
        &[
            ("RROUTER_CONFIG", "/nonexistent/rrouter.json"),
            ("RROUTER_PORT", &port),
        ],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("probe failed"), "{message}");
    assert!(!message.contains("config file"), "{message}");
}

#[test]
fn a_probe_names_the_address_it_tried_and_the_next_step() {
    let port = free_port();
    let output = run(&["--ready"], &[("RROUTER_PORT", &port.to_string())]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
    assert!(message.contains("/ready"), "{message}");
    assert!(message.contains("start rrouter"), "{message}");
}

#[test]
fn an_invalid_port_names_the_accepted_range() {
    let output = run(&["--check-config"], &[("RROUTER_PORT", "abc")]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("RROUTER_PORT=\"abc\""), "{message}");
    assert!(message.contains("0 to 65535"), "{message}");
    assert!(message.contains("20128"), "{message}");
}

#[test]
fn a_misspelled_variable_warns_but_check_config_still_passes() {
    let data = TempDir::new("typo");
    let output = run(
        &["--check-config"],
        &[
            ("RROUTER_DATA_DIR", data.path().to_str().unwrap()),
            ("RROUTER_PROT", "1"),
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("RROUTER_PROT"), "{message}");
    assert!(message.contains("docs/CONFIG.md"), "{message}");
}

#[test]
fn a_remote_host_without_admin_settings_stops_before_the_setup_code() {
    let data = TempDir::new("remote-host");
    let folder = data.path().join("data");
    let output = run(
        &[],
        &[
            ("RROUTER_HOST", "0.0.0.0"),
            ("RROUTER_DATA_DIR", folder.to_str().unwrap()),
        ],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = format!("{}{}", stdout(&output), stderr(&output));
    assert!(message.contains("is not loopback"), "{message}");
    assert!(message.contains("RROUTER_ALLOW_REMOTE_ADMIN"), "{message}");
    assert!(!message.contains("Setup code"), "{message}");
    assert!(
        !folder.exists(),
        "the data directory was created at {}",
        folder.display()
    );
}

#[test]
fn check_config_reports_a_remote_host_without_admin_settings() {
    let output = run(&["--check-config"], &[("RROUTER_HOST", "0.0.0.0")]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("is not loopback"), "{message}");
    assert!(message.contains("RROUTER_ALLOW_REMOTE_ADMIN"), "{message}");
    assert!(message.contains("RROUTER_ADMIN_TOKEN"), "{message}");
}

#[test]
fn startup_warns_about_a_misspelled_variable() {
    let data = TempDir::new("typo-startup");
    let blocker = data.path().join("not-a-directory");
    std::fs::write(&blocker, b"x").expect("write blocker");
    let output = run(
        &[],
        &[
            ("RROUTER_DATA_DIR", blocker.join("data").to_str().unwrap()),
            ("RROUTER_PROT", "1"),
        ],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("RROUTER_PROT"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn an_unusable_data_directory_names_the_path_and_the_variable() {
    let data = TempDir::new("data-dir");
    let blocker = data.path().join("not-a-directory");
    std::fs::write(&blocker, b"x").expect("write blocker");
    let target = blocker.join("data");
    let output = run(&[], &[("RROUTER_DATA_DIR", target.to_str().unwrap())]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(
        message.contains(target.to_str().unwrap()),
        "the failed path must be named: {message}"
    );
    assert!(message.contains("RROUTER_DATA_DIR"), "{message}");
}

#[test]
fn admin_commands_refuse_to_create_a_database_in_a_missing_data_directory() {
    let parent = TempDir::new("no-db-missing");
    let data = parent.path().join("none");
    let backup = parent.path().join("backup.db");
    let document = parent.path().join("free-mode.json");
    std::fs::write(&document, "{}").expect("write a free-mode document");
    let cases: [&[&str]; 5] = [
        &["admin", "show-setup-code"],
        &["admin", "reset-password", "nobody@example.test"],
        &["admin", "backup", backup.to_str().unwrap()],
        &["admin", "free-mode", "show"],
        &["admin", "free-mode", "import", document.to_str().unwrap()],
    ];
    for args in cases {
        let output = run(args, &[("RROUTER_DATA_DIR", data.to_str().unwrap())]);
        assert_eq!(code(&output), 1, "{args:?}: {}", stderr(&output));
        let message = stderr(&output);
        let db = data.join("rrouter.db");
        assert!(
            message.contains(db.to_str().unwrap()),
            "the database path must be named: {args:?}: {message}"
        );
        assert!(message.contains("RROUTER_DATA_DIR"), "{args:?}: {message}");
        assert!(
            message.contains("start `rrouter` first"),
            "the next step must be named: {args:?}: {message}"
        );
        assert!(!data.exists(), "{args:?} created the data directory");
        assert!(!backup.exists(), "{args:?} wrote a backup");
    }
}

#[test]
fn a_relative_data_directory_is_named_by_its_full_path() {
    let data = TempDir::new("relative-data-dir");
    let output = Command::new(env!("CARGO_BIN_EXE_rrouter"))
        .env_clear()
        .args(["admin", "show-setup-code"])
        .current_dir(data.path())
        .env("RROUTER_DATA_DIR", "./none")
        .output()
        .expect("run rrouter");
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let full = data.path().join("none").join("rrouter.db");
    assert!(
        stderr(&output).contains(full.to_str().unwrap()),
        "{}",
        stderr(&output)
    );
    assert!(
        !data.path().join("none").exists(),
        "the command created the data directory"
    );
}

#[test]
fn admin_commands_leave_an_empty_data_directory_empty() {
    let data = TempDir::new("no-db-empty");
    let output = run(
        &["admin", "show-setup-code"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let created: Vec<_> = std::fs::read_dir(data.path())
        .expect("read the data directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(created.is_empty(), "the command created {created:?}");
}

#[cfg(unix)]
#[test]
fn an_unreadable_data_directory_is_not_reported_as_missing() {
    use std::os::unix::fs::PermissionsExt;

    let data = TempDir::new("unreadable-data-dir");
    seed_database(data.path());
    let restore = || {
        std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o755))
            .expect("restore the data directory mode");
    };
    std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o000))
        .expect("make the data directory unreadable");
    if std::fs::read_dir(data.path()).is_ok() {
        restore();
        return;
    }
    let output = run(
        &["admin", "show-setup-code"],
        &[("RROUTER_DATA_DIR", data.path().to_str().unwrap())],
    );
    restore();
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    let db = data.path().join("rrouter.db");
    assert!(
        !message.contains("no rrouter database"),
        "an unreadable folder holds the database, it must not be called missing: {message}"
    );
    assert!(message.contains(db.to_str().unwrap()), "{message}");
    assert!(
        message.contains("RROUTER_DATA_DIR"),
        "the open error must name the folder variable: {message}"
    );
}

#[test]
fn an_existing_database_lets_the_admin_commands_run() {
    let data = TempDir::new("existing-db");
    seed_database(data.path());
    let envs = [("RROUTER_DATA_DIR", data.path().to_str().unwrap())];

    let setup = run(&["admin", "show-setup-code"], &envs);
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));
    assert!(!stdout(&setup).trim().is_empty(), "a setup code must print");

    let backup = data.path().join("backup.db");
    let written = run(&["admin", "backup", backup.to_str().unwrap()], &envs);
    assert_eq!(code(&written), 0, "{}", stderr(&written));
    assert!(backup.exists(), "{}", stderr(&written));

    let show = run(&["admin", "free-mode", "show"], &envs);
    assert_eq!(code(&show), 0, "{}", stderr(&show));
    assert!(
        stdout(&show).contains("nothing imported"),
        "{}",
        stdout(&show)
    );
}

#[test]
fn postgres_problems_name_the_next_action() {
    let data = TempDir::new("postgres-messages");
    let dir = data.path().to_str().unwrap();
    let explicit = run(
        &["--check-config"],
        &[
            ("RROUTER_DATA_DIR", dir),
            ("RROUTER_STORE_BACKEND", "postgres"),
        ],
    );
    assert_eq!(code(&explicit), 1, "{}", stderr(&explicit));
    let message = stderr(&explicit);
    assert!(
        message.contains("postgres://user:password@host:5432/dbname"),
        "{message}"
    );
    assert!(message.contains("openssl rand -hex 32"), "{message}");
    assert!(message.contains("RROUTER_MASTER_KEY"), "{message}");

    let implied = run(
        &["--check-config"],
        &[
            ("RROUTER_DATA_DIR", dir),
            (
                "RROUTER_DATABASE_URL",
                "postgres://rrouter:secret@127.0.0.1:1/rrouter",
            ),
        ],
    );
    assert_eq!(code(&implied), 1, "{}", stderr(&implied));
    let message = stderr(&implied);
    assert!(message.contains("RROUTER_MASTER_KEY"), "{message}");
    assert!(message.contains("openssl rand -hex 32"), "{message}");
    assert!(
        !message.contains("RROUTER_STORE_BACKEND"),
        "the URL selected Postgres, so the text must not claim a backend was set: {message}"
    );
}

#[test]
fn a_taken_port_names_the_address_and_the_next_step() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a test port");
    let port = listener.local_addr().expect("local addr").port();
    let data = TempDir::new("port-taken");
    let output = run(
        &[],
        &[
            ("RROUTER_DATA_DIR", data.path().to_str().unwrap()),
            ("RROUTER_PORT", &port.to_string()),
        ],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains(&format!("127.0.0.1:{port}")), "{message}");
    assert!(message.contains("RROUTER_PORT"), "{message}");
    assert!(
        !stdout(&output).contains("Setup code") && !message.contains("Setup code"),
        "a first start must not print a setup code it cannot honour: {message}"
    );
    assert!(
        !data.path().join("setup-code.txt").exists(),
        "a first start must not write a setup code it cannot honour"
    );
    drop(listener);
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind a free port")
        .local_addr()
        .expect("local addr")
        .port()
}

const MIGRATE_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn migrate(args: &[&str]) -> Output {
    run(
        &{
            let mut full = vec!["admin", "migrate-to-postgres"];
            full.extend_from_slice(args);
            full
        },
        &[],
    )
}

#[test]
fn migrate_without_a_master_key_names_the_original_key_and_its_file() {
    let data = TempDir::new("migrate-no-key");
    seed_database(data.path());
    let db = data.path().join("rrouter.db");
    let output = migrate(&[
        "--sqlite",
        db.to_str().unwrap(),
        "--postgres",
        "postgres://someone:secret-password@127.0.0.1:1/rrouter",
    ]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("must be the original key"), "{message}");
    assert!(message.contains("master.key"), "{message}");
    assert!(
        message.contains(&format!(
            "od -An -v -tx1 < '{}'",
            data.path().join("master.key").display()
        )),
        "{message}"
    );
    assert!(
        !message.contains("readable across all replicas"),
        "{message}"
    );
    assert!(!message.contains("storage failure"), "{message}");
    assert!(!message.contains("secret-password"), "{message}");
    assert!(stdout(&output).is_empty(), "{}", stdout(&output));
}

#[test]
fn migrate_checks_the_sqlite_file_before_the_master_key() {
    let data = TempDir::new("migrate-no-file");
    let missing = data.path().join("rrouter.db");
    let output = migrate(&[
        "--sqlite",
        missing.to_str().unwrap(),
        "--postgres",
        "postgres://someone:secret-password@127.0.0.1:1/rrouter",
    ]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("does not exist"), "{message}");
    assert!(message.contains(missing.to_str().unwrap()), "{message}");
    assert!(message.contains("--sqlite"), "{message}");
    assert!(!message.contains("RROUTER_MASTER_KEY"), "{message}");
    assert!(!message.contains("storage failure"), "{message}");
}

#[test]
fn migrate_checks_the_postgres_url_before_the_master_key() {
    let data = TempDir::new("migrate-bad-url");
    seed_database(data.path());
    let db = data.path().join("rrouter.db");
    let output = migrate(&[
        "--sqlite",
        db.to_str().unwrap(),
        "--postgres",
        "postgres://someone:secret-password@127.0.0.1:not-a-port/rrouter",
    ]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("is not a valid Postgres URL"), "{message}");
    assert!(
        message.contains("postgres://user:password@host:5432/database"),
        "{message}"
    );
    assert!(!message.contains("RROUTER_MASTER_KEY"), "{message}");
    assert!(!message.contains("storage failure"), "{message}");
    assert!(!message.contains("secret-password"), "{message}");
}

#[test]
fn migrate_refuses_a_file_that_is_not_a_database() {
    let data = TempDir::new("migrate-not-a-db");
    let db = data.path().join("rrouter.db");
    std::fs::write(&db, "x".repeat(200)).expect("write a file that is not a database");
    let output = migrate(&[
        "--sqlite",
        db.to_str().unwrap(),
        "--postgres",
        "postgres://someone:secret-password@127.0.0.1:1/rrouter",
    ]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(
        message.contains("cannot use") && message.contains("as a SQLite database"),
        "{message}"
    );
    assert!(message.contains(db.to_str().unwrap()), "{message}");
    assert!(message.contains("--sqlite"), "{message}");
    assert!(!message.contains("storage failure"), "{message}");
    assert!(!message.contains("secret-password"), "{message}");
}

#[test]
fn migrate_reports_an_unreachable_postgres_without_the_url() {
    let data = TempDir::new("migrate-unreachable");
    seed_database(data.path());
    let db = data.path().join("rrouter.db");
    let port = free_port();
    let output = migrate(&[
        "--sqlite",
        db.to_str().unwrap(),
        "--postgres",
        &format!("postgres://someone:secret-password@127.0.0.1:{port}/rrouter"),
        "--master-key",
        MIGRATE_KEY,
    ]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("cannot connect to Postgres"), "{message}");
    assert!(
        message.contains("postgres://user:password@host:5432/database"),
        "{message}"
    );
    assert!(!message.contains("storage failure"), "{message}");
    assert!(!message.contains("secret-password"), "{message}");
    assert!(stdout(&output).is_empty(), "{}", stdout(&output));
}

#[test]
fn migrate_never_echoes_a_secret_from_an_unknown_argument() {
    let output = migrate(&[
        "--sqlite",
        "/nonexistent/rrouter.db",
        "--postgres=postgres://someone:secret-password@127.0.0.1:5432/rrouter",
        "--master-key=secret-key-hex",
    ]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("unknown argument"), "{message}");
    assert!(
        message.contains("usage: rrouter admin migrate-to-postgres"),
        "{message}"
    );
    assert!(!message.contains("secret-password"), "{message}");
    assert!(!message.contains("secret-key-hex"), "{message}");
    assert!(!message.contains("postgres://"), "{message}");
}

#[test]
fn the_master_key_hint_runs_with_a_path_that_has_a_space_and_an_apostrophe() {
    let data = TempDir::new("migrate-od-quote");
    let folder = data.path().join("move dir's");
    std::fs::create_dir_all(&folder).expect("folder");
    let db = folder.join("rrouter.db");
    std::fs::write(&db, "").expect("empty database file");
    let key: [u8; 32] = std::array::from_fn(|index| index as u8);
    std::fs::write(folder.join("master.key"), key).expect("key file");

    let output = migrate(&[
        "--sqlite",
        db.to_str().unwrap(),
        "--postgres",
        "postgres://someone:secret-password@127.0.0.1:1/rrouter",
    ]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("move dir's/master.key"), "{message}");
    let hint = message
        .lines()
        .find(|line| line.trim_start().starts_with("--master-key \""))
        .map(str::trim)
        .expect("the od hint line");
    assert!(hint.contains("od -An -v -tx1 < '"), "{hint}");
    assert!(hint.contains("'\\''"), "{hint}");
    assert!(!hint.contains("secret-password"), "{hint}");

    let expected: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
    let evaluated = Command::new("sh")
        .arg("-c")
        .arg(format!("set -- {hint}; printf '%s' \"$2\""))
        .output()
        .expect("run the printed command");
    assert_eq!(
        String::from_utf8_lossy(&evaluated.stdout),
        expected,
        "{}",
        String::from_utf8_lossy(&evaluated.stderr)
    );
}

#[test]
fn a_positional_argument_is_named_by_position_and_never_by_its_text() {
    let output = migrate(&[
        "--sqlite",
        "/nonexistent/rrouter.db",
        "postgres://someone:dummy@localhost/db?sslmode=require",
    ]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(
        message.contains("an argument in position 3 was not expected"),
        "{message}"
    );
    assert!(!message.contains("dummy"), "{message}");
    assert!(!message.contains("someone"), "{message}");
    assert!(!message.contains("sslmode"), "{message}");
    assert!(!message.contains("localhost"), "{message}");
    assert!(!message.contains("postgres://"), "{message}");
}

fn warned(envs: &[(&str, &str)]) -> String {
    let output = run(&["--check-config"], envs);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    stderr(&output)
}

fn refused(envs: &[(&str, &str)]) -> String {
    let output = run(&["--check-config"], envs);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    stderr(&output)
}

fn refused_file(tag: &str, body: &str) -> String {
    let data = TempDir::new(tag);
    let path = data.path().join("rrouter.json");
    std::fs::write(&path, body).expect("write the config file");
    let output = run(
        &["--check-config"],
        &[("RROUTER_CONFIG", path.to_str().unwrap())],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    stderr(&output)
}

#[test]
fn a_quoted_timeout_names_the_field_and_the_shape_it_takes() {
    let message = refused_file("config-quoted-timeout", r#"{"request_timeout_secs":"abc"}"#);
    assert!(
        message.contains("field \"request_timeout_secs\""),
        "{message}"
    );
    assert!(message.contains("whole number"), "{message}");
    assert!(message.contains("without quotes"), "{message}");
    assert!(message.contains("line 1 column"), "{message}");
    assert!(!message.contains("u64"), "{message}");
    assert!(!message.contains("invalid type"), "{message}");
}

#[test]
fn a_quoted_attempt_count_is_refused_by_name() {
    let message = refused_file("config-quoted-attempts", r#"{"max_attempts":"2"}"#);
    assert!(message.contains("field \"max_attempts\""), "{message}");
    assert!(message.contains("without quotes"), "{message}");
    assert!(!message.contains("invalid type"), "{message}");
}

#[test]
fn a_port_in_the_file_points_at_the_environment_instead_of_the_value() {
    let message = refused_file("config-port-type", r#"{"port":"abc"}"#);
    assert!(message.contains("RROUTER_PORT"), "{message}");
    assert!(message.contains("fixed at startup"), "{message}");
    assert!(!message.contains("takes a whole number"), "{message}");
    assert!(!message.contains("did you mean"), "{message}");
    assert!(!message.contains("u16"), "{message}");
}

#[test]
fn a_near_miss_for_a_bind_setting_points_at_the_environment() {
    let message = refused_file("config-port-near", r#"{"prot":8080}"#);
    assert!(message.contains("\"prot\""), "{message}");
    assert!(message.contains("RROUTER_PORT"), "{message}");
    assert!(!message.contains("did you mean \"port\""), "{message}");

    let message = refused_file("config-host-near", r#"{"hsot":"0.0.0.0"}"#);
    assert!(message.contains("\"hsot\""), "{message}");
    assert!(message.contains("RROUTER_HOST"), "{message}");
    assert!(!message.contains("did you mean \"host\""), "{message}");
}

#[test]
fn a_quoted_switch_is_told_it_takes_true_or_false() {
    let message = refused_file("config-quoted-bool", r#"{"require_api_key":"yes"}"#);
    assert!(message.contains("field \"require_api_key\""), "{message}");
    assert!(
        message.contains("true or false, without quotes"),
        "{message}"
    );
    assert!(!message.contains("invalid type"), "{message}");
}

#[test]
fn an_array_at_the_top_level_is_told_to_hold_one_object() {
    let message = refused_file("config-array", "[]");
    assert!(
        message.contains("must hold one JSON object at the top level"),
        "{message}"
    );
    assert!(
        message.contains(r#"{"require_api_key": true}"#),
        "{message}"
    );
    assert!(!message.contains("FileConfig"), "{message}");
}

#[test]
fn an_empty_config_file_says_so_and_names_the_variable() {
    let message = refused_file("config-empty", "");
    assert!(message.contains("the file is empty"), "{message}");
    assert!(
        message.contains(r#"{"require_api_key": true}"#),
        "{message}"
    );
    assert!(message.contains("unset RROUTER_CONFIG"), "{message}");
}

#[test]
fn a_yaml_config_file_is_told_the_file_must_be_json() {
    let message = refused_file("config-yaml", "port: 8080");
    assert!(message.contains("must be JSON"), "{message}");
    assert!(message.contains("YAML"), "{message}");
    assert!(!message.contains("expected value"), "{message}");
}

#[test]
fn a_trailing_comma_keeps_its_position_and_says_what_to_remove() {
    let message = refused_file("config-trailing", r#"{"require_api_key": true,}"#);
    assert!(message.contains("line 1 column"), "{message}");
    assert!(message.contains("trailing comma"), "{message}");
    assert!(message.contains("remove the comma"), "{message}");
}

#[test]
fn a_misspelled_key_suggests_the_nearest_setting() {
    let message = refused_file("config-misspelled", r#"{"strateg":"weighted"}"#);
    assert!(message.contains("\"strateg\""), "{message}");
    assert!(message.contains("did you mean \"strategy\""), "{message}");
    assert!(message.contains("docs/CONFIG.md"), "{message}");
    assert!(!message.contains("expected one of"), "{message}");
    assert!(!message.contains("semantic_cache"), "{message}");
}

#[test]
fn an_enum_value_is_not_taken_out_of_the_error_text() {
    let message = refused_file(
        "config-enum-quote",
        r#"{"failure_policy":{"classes":{"auth":"bad, expected one of `CANARY_SECRET`"}}}"#,
    );
    assert!(
        message.contains("retry_same, failover, stop"),
        "the accepted names must be listed: {message}"
    );
    assert!(!message.contains("CANARY_SECRET"), "{message}");
}

#[test]
fn an_environment_only_setting_names_its_variable() {
    let message = refused_file("config-env-only", r#"{"redis_url":"redis://h"}"#);
    assert!(message.contains("\"redis_url\""), "{message}");
    assert!(message.contains("RROUTER_REDIS_URL"), "{message}");
    assert!(message.contains("environment"), "{message}");
    assert!(!message.contains("did you mean"), "{message}");
}

#[test]
fn an_inline_secret_is_refused_by_field_name_and_not_echoed() {
    let message = refused_file("config-inline-secret", r#"{"admin_token":"env:NOPE"}"#);
    assert!(message.contains("field \"admin_token\""), "{message}");
    assert!(
        message.contains("inline secrets are not allowed"),
        "{message}"
    );
    assert!(message.contains("key_env"), "{message}");
    assert!(message.contains("key_file"), "{message}");
    assert!(
        !message.contains("NOPE"),
        "the value must not be echoed: {message}"
    );
}

#[test]
fn a_nested_wrong_type_names_the_path_and_not_the_value() {
    let message = refused_file(
        "config-nested-secret",
        r#"{"health":{"min_samples":"sk-ant-nested-secret"}}"#,
    );
    assert!(
        message.contains("field \"health.min_samples\""),
        "{message}"
    );
    assert!(message.contains("whole number"), "{message}");
    assert!(
        !message.contains("sk-ant"),
        "the value must not be echoed: {message}"
    );
}

#[test]
fn a_nested_value_of_the_wrong_shape_is_not_echoed_either() {
    let message = refused_file(
        "config-egress-secret",
        r#"{"egress":{"pool":[{"id":"a","max_rps":"sk-ant-egress-secret"}]}}"#,
    );
    assert!(message.contains("egress.pool[0]"), "{message}");
    assert!(message.contains("expected f64"), "{message}");
    assert!(
        !message.contains("sk-ant"),
        "the value must not be echoed: {message}"
    );
}

#[test]
fn a_duplicate_egress_id_is_named() {
    let message = refused_file(
        "config-egress-duplicate",
        r#"{"egress":{"pool":[{"id":"edge-a","base_url":"https://a.example/v1"},{"id":"edge-a","base_url":"https://b.example/v1"}]}}"#,
    );
    assert!(message.contains("egress.pool[1]"), "{message}");
    assert!(message.contains("duplicate id \"edge-a\""), "{message}");
}

#[test]
fn a_base_url_shows_only_its_host() {
    let message = refused_file(
        "config-egress-address",
        r#"{"egress":{"pool":[{"id":"a","base_url":"ftp://user:sk-ant-pass@h.example/v1?key=sk-ant-query"}]}}"#,
    );
    assert!(
        message.contains("base_url \"ftp://h.example/\""),
        "{message}"
    );
    assert!(
        !message.contains("sk-ant"),
        "credentials and the query must not be echoed: {message}"
    );
    assert!(
        !message.contains("v1"),
        "the path must not be echoed: {message}"
    );
}

#[test]
fn a_secret_in_a_fragment_a_path_or_an_opaque_url_stays_hidden() {
    let fragment = refused_file(
        "config-egress-fragment",
        r#"{"egress":{"pool":[{"id":"a","base_url":"ftp://h.example/v1#token=sk-ant-fragment"}]}}"#,
    );
    assert!(
        fragment.contains("base_url \"ftp://h.example/\""),
        "{fragment}"
    );
    assert!(!fragment.contains("sk-ant"), "{fragment}");

    let path = refused_file(
        "config-egress-path",
        r#"{"egress":{"pool":[{"id":"a","base_url":"ftp://h.example/sk-ant-path"}]}}"#,
    );
    assert!(!path.contains("sk-ant"), "{path}");

    for (tag, base) in [
        ("config-egress-mailto", "mailto:sk-ant-mailto@host"),
        ("config-egress-opaque", "custom:sk-ant-opaque"),
        ("config-egress-file", "file:///etc/sk-ant-file"),
    ] {
        let message = refused_file(
            tag,
            &format!(r#"{{"egress":{{"pool":[{{"id":"a","base_url":"{base}"}}]}}}}"#),
        );
        assert!(!message.contains("sk-ant"), "{message}");
    }
}

#[test]
fn a_public_url_without_a_scheme_warns_and_the_check_still_passes() {
    let message = warned(&[("RROUTER_PUBLIC_URL", "rrouter.example.com")]);
    assert!(message.contains("warning: RROUTER_PUBLIC_URL"), "{message}");
    assert!(message.contains("https://rrouter.example.com"), "{message}");
    assert!(
        message.contains("no link back to the dashboard"),
        "{message}"
    );
}

#[test]
fn a_model_sync_interval_that_is_not_seconds_warns_about_the_default() {
    let message = warned(&[("RROUTER_MODEL_SYNC_INTERVAL_SECS", "1h")]);
    assert!(
        message.contains("warning: RROUTER_MODEL_SYNC_INTERVAL_SECS"),
        "{message}"
    );
    assert!(message.contains("21600"), "{message}");
    let floor = warned(&[("RROUTER_MODEL_SYNC_INTERVAL_SECS", "100")]);
    assert!(floor.contains("below the 300-second floor"), "{floor}");
}

#[test]
fn a_reader_count_that_is_not_a_number_warns_about_the_target_metric() {
    let message = warned(&[("RROUTER_STORE_READERS", "text")]);
    assert!(
        message.contains("warning: RROUTER_STORE_READERS"),
        "{message}"
    );
    assert!(message.contains("whole number"), "{message}");
    assert!(message.contains("example: 8"), "{message}");
}

#[test]
fn a_reader_count_of_zero_keeps_the_pool_off_and_warns_nothing() {
    let message = warned(&[("RROUTER_STORE_READERS", "0")]);
    assert!(message.is_empty(), "{message}");
}

#[test]
fn blank_values_warn_about_nothing() {
    let message = warned(&[
        ("RROUTER_PUBLIC_URL", ""),
        ("RROUTER_STORE_READERS", ""),
        ("RROUTER_EGRESS_POOL", ""),
        ("RROUTER_MODEL_SYNC_INTERVAL_SECS", ""),
        ("RROUTER_DEPLOYMENT", ""),
        ("RROUTER_STATIC_DIR", ""),
        ("RROUTER_CORS_ORIGINS", ""),
    ]);
    assert!(message.is_empty(), "{message}");
}

#[test]
fn a_loopback_ipv6_public_url_is_accepted() {
    let message = warned(&[("RROUTER_PUBLIC_URL", "http://[::1]:9000")]);
    assert!(message.is_empty(), "{message}");
}

#[test]
fn an_unknown_deployment_warns_and_still_behaves_as_binary() {
    let message = warned(&[("RROUTER_DEPLOYMENT", "foo")]);
    assert!(message.contains("warning: RROUTER_DEPLOYMENT"), "{message}");
    assert!(message.contains("treats it as binary"), "{message}");
    assert!(message.contains("example: helm"), "{message}");
}

#[test]
fn a_broken_egress_pool_warns_once_and_never_echoes_the_value() {
    let message = warned(&[(
        "RROUTER_EGRESS_POOL",
        "{\"pool\":\"nope\",\"secret_ref\":\"hunter2\"}",
    )]);
    assert_eq!(
        message.matches("RROUTER_EGRESS_POOL").count(),
        1,
        "{message}"
    );
    assert!(message.contains("no egress proxies"), "{message}");
    assert!(!message.contains("hunter2"), "{message}");
}

#[test]
fn a_redis_url_that_does_not_parse_fails_the_check_without_the_value() {
    let message = refused(&[("RROUTER_REDIS_URL", "localhost:6379")]);
    assert!(message.contains("RROUTER_REDIS_URL"), "{message}");
    assert!(message.contains("redis://host:6379/0"), "{message}");
    assert!(!message.contains("localhost:6379"), "{message}");

    let reachable = warned(&[("RROUTER_REDIS_URL", "redis://127.0.0.1:1/0")]);
    assert!(
        reachable.is_empty(),
        "a parseable URL must not connect: {reachable}"
    );

    let tls = refused(&[("RROUTER_REDIS_URL", "rediss://:TESTPASS@h:6379/0")]);
    assert!(tls.contains("rediss://"), "{tls}");
    assert!(tls.contains("cannot connect to Redis over TLS"), "{tls}");
    assert!(tls.contains("stunnel"), "{tls}");
    assert!(tls.contains("redis://host:6379/0"), "{tls}");
    assert!(
        !tls.contains("TESTPASS"),
        "the URL must not be printed: {tls}"
    );
}

#[test]
fn the_start_does_fail_on_a_redis_url_that_does_not_parse() {
    let data = TempDir::new("redis-url");
    let folder = data.path().join("data");
    let output = run(
        &[],
        &[
            ("RROUTER_DATA_DIR", folder.to_str().unwrap()),
            ("RROUTER_REDIS_URL", "localhost:6379"),
        ],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("RROUTER_REDIS_URL"), "{message}");
    assert!(message.contains("redis://host:6379/0"), "{message}");
    assert!(!message.contains("localhost:6379"), "{message}");

    let tls = stderr(&run(
        &[],
        &[
            ("RROUTER_DATA_DIR", folder.join("tls").to_str().unwrap()),
            ("RROUTER_REDIS_URL", "rediss://h:6379/0"),
        ],
    ));
    assert!(tls.contains("cannot connect to Redis over TLS"), "{tls}");
}

#[cfg(not(feature = "otel"))]
#[test]
fn otel_settings_without_the_feature_warn_that_they_do_nothing() {
    let message = warned(&[
        ("RROUTER_OTEL_ENDPOINT", "https://collector:4318/v1/traces"),
        ("RROUTER_OTEL_SERVICE_NAME", "rrouter"),
    ]);
    assert!(
        message.contains("warning: RROUTER_OTEL_ENDPOINT"),
        "{message}"
    );
    assert!(message.contains("RROUTER_OTEL_SERVICE_NAME"), "{message}");
    assert!(message.contains("no effect"), "{message}");
    assert!(message.contains("otel"), "{message}");
}

#[test]
fn a_cors_origin_that_a_browser_never_sends_warns() {
    let message = warned(&[("RROUTER_CORS_ORIGINS", "example.com")]);
    assert!(
        message.contains("warning: RROUTER_CORS_ORIGINS"),
        "{message}"
    );
    assert!(
        message.contains("example: https://example.com"),
        "{message}"
    );
    let token = warned(&[("RROUTER_CORS_ORIGINS", "https://host/?token=TESTONLY")]);
    assert!(token.contains("RROUTER_CORS_ORIGINS"), "{token}");
    assert!(!token.contains("TESTONLY"), "the entry must not be echoed");
    assert!(warned(&[("RROUTER_CORS_ORIGINS", "null")]).is_empty());
}

#[test]
fn a_missing_static_directory_warns() {
    let message = warned(&[("RROUTER_STATIC_DIR", "/nope/rrouter-static")]);
    assert!(message.contains("warning: RROUTER_STATIC_DIR"), "{message}");
    assert!(message.contains("/nope/rrouter-static"), "{message}");
    assert!(message.contains("404"), "{message}");
}

#[test]
fn a_bad_boolean_names_the_accepted_words() {
    let message = refused(&[("RROUTER_REQUIRE_API_KEY", "maybe")]);
    assert!(
        message.contains("RROUTER_REQUIRE_API_KEY=\"maybe\""),
        "{message}"
    );
    assert!(message.contains("true or false"), "{message}");
}

#[test]
fn a_bad_duration_asks_for_whole_seconds() {
    let message = refused(&[("RROUTER_REQUEST_TIMEOUT_SECS", "5m")]);
    assert!(
        message.contains("RROUTER_REQUEST_TIMEOUT_SECS=\"5m\""),
        "{message}"
    );
    assert!(message.contains("for example 300"), "{message}");
}

#[test]
fn good_values_produce_no_warning() {
    let static_dir = TempDir::new("static-good");
    std::fs::write(static_dir.path().join("index.html"), b"<html></html>").expect("index");
    let message = warned(&[
        ("RROUTER_PUBLIC_URL", "https://rrouter.example.com"),
        ("RROUTER_MODEL_SYNC_INTERVAL_SECS", "21600"),
        ("RROUTER_STORE_READERS", "4"),
        ("RROUTER_DEPLOYMENT", "helm"),
        (
            "RROUTER_EGRESS_POOL",
            "{\"pool\":[{\"id\":\"proxy\",\"base_url\":\"http://127.0.0.1:8080\"}]}",
        ),
        ("RROUTER_REDIS_URL", "redis://127.0.0.1:6379/0"),
        ("RROUTER_CORS_ORIGINS", "https://example.com"),
        ("RROUTER_STATIC_DIR", static_dir.path().to_str().unwrap()),
        ("RROUTER_REQUIRE_API_KEY", "true"),
        ("RROUTER_REQUEST_TIMEOUT_SECS", "300"),
    ]);
    assert!(message.is_empty(), "{message}");
}

#[test]
fn a_start_names_a_broken_egress_pool_once() {
    let data = TempDir::new("egress-start");
    let blocker = data.path().join("not-a-directory");
    std::fs::write(&blocker, b"x").expect("write blocker");
    let output = run(
        &[],
        &[
            ("RROUTER_DATA_DIR", blocker.join("data").to_str().unwrap()),
            ("RROUTER_EGRESS_POOL", "{\"pool\":\"nope\"}"),
        ],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let written = format!("{}{}", stdout(&output), stderr(&output));
    assert_eq!(
        written.matches("RROUTER_EGRESS_POOL").count(),
        1,
        "{written}"
    );
}
