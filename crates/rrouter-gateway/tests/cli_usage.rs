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
fn reset_password_for_an_unknown_email_names_the_next_step() {
    let data = TempDir::new("reset-unknown");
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
    assert!(message.contains("Access > Users"), "{message}");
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
fn free_mode_import_for_a_missing_file_names_the_argument() {
    let data = TempDir::new("free-mode-missing");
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
    drop(listener);
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind a free port")
        .local_addr()
        .expect("local addr")
        .port()
}
