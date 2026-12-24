use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rrouter_gateway::auth::Auth;
use rrouter_gateway::logging::{self, NonBlockingWriter};
use rrouter_gateway::{
    app,
    config::{Config, Loaded, LogFormat, Origin, RoutingSettings},
    AppState, DOCS_BASE_URL,
};
use rrouter_store::{hash_password, random_token, Store};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;

const BANNER: &str = "rrouter";

const FLAGS: &[&str] = &[
    "--check-config",
    "--healthcheck",
    "--help",
    "--print-config",
    "--ready",
    "--version",
    "-h",
    "-V",
];

const ADMIN_USAGE: &str = "usage: rrouter admin <command>
  show-setup-code                     print the first-run setup code
  reset-password <email>              set a new random password for that account
  backup <file>                       write a consistent backup, then exit
  free-mode import <file>             validate and apply a free-mode document
  free-mode show                      print what free mode imported
  migrate-to-postgres --sqlite <path> --postgres <url> [--master-key <key>]
                                      copy a SQLite database into Postgres";

fn usage_error(message: &str) -> ExitCode {
    eprintln!("rrouter: {message}");
    eprintln!("{ADMIN_USAGE}");
    ExitCode::from(2)
}

fn help_text() -> String {
    format!(
        "rrouter {version} — one endpoint for every model

usage:  rrouter                        start the server (no arguments)
        rrouter --check-config         validate the environment and config file
        rrouter --print-config         print the effective configuration
        rrouter --healthcheck          probe the running server's /health
        rrouter --ready                probe the running server's /ready
        rrouter admin <command> ...    local administration, see below

Started with no arguments, rrouter serves on http://127.0.0.1:20128 and keeps its
SQLite database, key material and dashboard state in ./data. Every setting is an
environment variable; a JSON file named by RROUTER_CONFIG is merged underneath
them. An unknown argument exits 2.

flags:
  -h, --help          print this help and exit
  -V, --version       print the version and exit
      --check-config  validate the environment and config file, exit 0 or 1
      --print-config  print the effective configuration without secrets
      --healthcheck   GET /health and exit 0 when it answers 200
      --ready         GET /ready (reads the store) and exit 0 when it answers 200

admin commands:
  admin show-setup-code                    print the first-run setup code
  admin reset-password <email>             set a new random password
  admin backup <file>                      write a consistent backup
  admin free-mode import <file>            apply a free-mode document
  admin free-mode show                     print what free mode imported
  admin migrate-to-postgres --sqlite <path> --postgres <url> [--master-key <key>]

environment:
  RROUTER_HOST      address to bind (default 127.0.0.1)
  RROUTER_PORT      port to bind (default 20128; 0 picks a free port)
  RROUTER_DATA_DIR  data directory (default ./data)
  RROUTER_CONFIG    JSON config file merged under the environment

docs: {docs}/CONFIG.md lists every setting;
      {docs}/DEPLOY.md covers Docker,
      Helm and systemd. `rrouter admin <command>` without the right arguments
      prints the command list above.
",
        version = env!("CARGO_PKG_VERSION"),
        docs = DOCS_BASE_URL
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("admin") {
        return admin(&args[1..]);
    }
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "--help" | "-h" | "help"))
    {
        println!("{}", help_text());
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("rrouter {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if let Some(unknown) = args.iter().find(|a| !FLAGS.contains(&a.as_str())) {
        eprintln!("rrouter: unknown argument {unknown:?}");
        if let Some(example) = setting_flag_hint(unknown) {
            eprintln!("rrouter: settings are environment variables: {example}");
        }
        eprintln!(
            "rrouter: run `rrouter --help` for the flags, or `rrouter` with no arguments to start the server"
        );
        return ExitCode::from(2);
    }
    if args.iter().any(|a| a == "--healthcheck") {
        return healthcheck();
    }
    if args.iter().any(|a| a == "--ready") {
        return readycheck();
    }

    let loaded = match Config::load_env() {
        Ok(loaded) => loaded,
        Err(problem) => {
            eprintln!("rrouter: invalid configuration: {problem}");
            return ExitCode::FAILURE;
        }
    };
    if args.iter().any(|a| a == "--check-config") {
        return check_config(&loaded);
    }
    if args.iter().any(|a| a == "--print-config") {
        match serde_json::to_string_pretty(&loaded.redacted()) {
            Ok(json) => println!("{json}"),
            Err(e) => {
                eprintln!("rrouter: cannot render config: {e}");
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }

    #[cfg(feature = "otel")]
    let result = run(loaded.config, loaded.routing, loaded.ha, loaded.otel);
    #[cfg(not(feature = "otel"))]
    let result = run(loaded.config, loaded.routing, loaded.ha);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            eprintln!("rrouter: {e}");
            ExitCode::FAILURE
        }
    }
}

fn check_config(loaded: &Loaded) -> ExitCode {
    let (env, file, defaults) = loaded.sources.counts();
    match &loaded.config_file {
        Some(path) => println!("config file: {}", path.display()),
        None => println!("config file: none (RROUTER_CONFIG is unset)"),
    }
    if let Some(problem) = remote_admin_problem(&loaded.config) {
        eprintln!("rrouter: {problem}");
        return ExitCode::FAILURE;
    }
    if let Some(problem) = redis_problem(&loaded.ha) {
        eprintln!("rrouter: {problem}");
        return ExitCode::FAILURE;
    }
    println!("config ok: {env} from the environment, {file} from the file, {defaults} default");
    for name in rrouter_gateway::config::unknown_env_vars() {
        eprintln!("rrouter: warning: {}", unknown_env_message(&name));
    }
    for warning in rrouter_gateway::config::warnings(&loaded.config) {
        eprintln!("rrouter: warning: {warning}");
    }
    ExitCode::SUCCESS
}

fn redis_problem(ha: &rrouter_gateway::config::HaConfig) -> Option<String> {
    let url = ha.redis_url.as_deref()?;
    rrouter_gateway::redis_coord::url_problem(url)
}

fn remote_admin_problem(config: &Config) -> Option<String> {
    if !config.host.is_loopback() && !config.allow_remote_admin {
        return Some(format!(
            "RROUTER_HOST={} is not loopback but RROUTER_ALLOW_REMOTE_ADMIN is false; \
             set RROUTER_ALLOW_REMOTE_ADMIN=true and RROUTER_ADMIN_TOKEN=<token> to serve \
             the admin API remotely, or bind 127.0.0.1",
            config.host
        ));
    }
    if config.allow_remote_admin && config.admin_token.is_none() {
        return Some(
            "RROUTER_ALLOW_REMOTE_ADMIN=true requires RROUTER_ADMIN_TOKEN; remote admin is \
             authenticated by the token, never by the peer address"
                .to_string(),
        );
    }
    None
}

fn setting_flag_hint(argument: &str) -> Option<&'static str> {
    match argument.split('=').next().unwrap_or_default() {
        "--port" => Some("RROUTER_PORT=8080 rrouter"),
        "--host" => Some("RROUTER_HOST=0.0.0.0 rrouter"),
        "--data-dir" => Some("RROUTER_DATA_DIR=/var/lib/rrouter rrouter"),
        "--config" => Some("RROUTER_CONFIG=/etc/rrouter/config.json rrouter"),
        _ => None,
    }
}

fn unknown_env_message(name: &str) -> String {
    format!(
        "{name} is not a setting rrouter knows; check the spelling against `rrouter --help` and {DOCS_BASE_URL}/CONFIG.md"
    )
}

fn healthcheck() -> ExitCode {
    probe_env("/health")
}

fn readycheck() -> ExitCode {
    probe_env("/ready")
}

fn probe_env(path: &str) -> ExitCode {
    let host = std::env::var("RROUTER_HOST")
        .ok()
        .filter(|host| !host.trim().is_empty())
        .unwrap_or_else(|| rrouter_gateway::config::DEFAULT_HOST.to_string());
    let host = if host == "0.0.0.0" || host == "::" {
        "127.0.0.1".to_string()
    } else {
        host
    };
    let port = match std::env::var("RROUTER_PORT") {
        Ok(raw) => match rrouter_gateway::config::parse_port(&raw) {
            Ok(port) => port,
            Err(problem) => {
                eprintln!("rrouter: invalid configuration: RROUTER_PORT={raw:?} {problem}");
                return ExitCode::FAILURE;
            }
        },
        Err(_) => rrouter_gateway::config::DEFAULT_PORT,
    };
    if port == 0 {
        eprintln!(
            "rrouter: invalid configuration: RROUTER_PORT=0 asks the server to pick a free \
             port, so a probe cannot guess it; set RROUTER_PORT to the port the server bound"
        );
        return ExitCode::FAILURE;
    }
    let target = if host.contains(':') {
        format!("http://[{host}]:{port}{path}")
    } else {
        format!("http://{host}:{port}{path}")
    };
    match probe_health(&host, port, path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rrouter: probe failed: {target}: {e}");
            eprintln!(
                "rrouter: start rrouter with `rrouter` or point the probe at a running \
                 instance with RROUTER_HOST and RROUTER_PORT"
            );
            ExitCode::FAILURE
        }
    }
}

enum AdminCommand<'a> {
    ShowSetupCode,
    ResetPassword(&'a str),
    Backup(&'a str),
    FreeModeImport(&'a str),
    FreeModeShow,
}

fn parse_admin(args: &[String]) -> Result<AdminCommand<'_>, String> {
    match args {
        [] => Err("admin needs a subcommand".to_string()),
        [command, rest @ ..] if command == "show-setup-code" => match rest {
            [] => Ok(AdminCommand::ShowSetupCode),
            _ => Err("admin show-setup-code takes no arguments".to_string()),
        },
        [command, rest @ ..] if command == "reset-password" => match rest {
            [email] => Ok(AdminCommand::ResetPassword(email)),
            [] => Err(
                "admin reset-password needs an email address: `rrouter admin reset-password <email>`"
                    .to_string(),
            ),
            _ => Err("admin reset-password takes exactly one email address".to_string()),
        },
        [command, rest @ ..] if command == "backup" => match rest {
            [file] => Ok(AdminCommand::Backup(file)),
            [] => Err(
                "admin backup needs a file path: `rrouter admin backup <file>`".to_string(),
            ),
            _ => Err("admin backup takes exactly one file path".to_string()),
        },
        [command, rest @ ..] if command == "free-mode" => match rest {
            [action, file] if action == "import" => Ok(AdminCommand::FreeModeImport(file)),
            [action] if action == "show" => Ok(AdminCommand::FreeModeShow),
            [action] if action == "import" => Err(
                "admin free-mode import needs a file path: `rrouter admin free-mode import <file>`"
                    .to_string(),
            ),
            [] => Err("admin free-mode needs `import <file>` or `show`".to_string()),
            [action, ..] if action == "show" => {
                Err("admin free-mode show takes no arguments".to_string())
            }
            [action, ..] if action == "import" => {
                Err("admin free-mode import takes exactly one file path".to_string())
            }
            [action, ..] => Err(format!(
                "unknown admin free-mode subcommand {action:?}; use `import <file>` or `show`"
            )),
        },
        [command, ..] => Err(format!(
            "unknown admin subcommand {command:?}; run `rrouter admin --help` for the list"
        )),
    }
}

fn admin(args: &[String]) -> ExitCode {
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "--help" | "-h" | "help"))
    {
        println!("{ADMIN_USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) == Some("migrate-to-postgres") {
        return admin_migrate_to_postgres(&args[1..]);
    }
    let command = match parse_admin(args) {
        Ok(command) => command,
        Err(message) => return usage_error(&message),
    };
    let loaded = match Config::load_env() {
        Ok(loaded) => loaded,
        Err(problem) => {
            eprintln!("rrouter: invalid configuration: {problem}");
            return ExitCode::FAILURE;
        }
    };
    let master_key_origin = loaded.sources.origin("master_key");
    let config = loaded.config;
    let ha = loaded.ha;
    if let Some(problem) = missing_database(&config, &ha) {
        eprintln!("rrouter: {problem}");
        return ExitCode::FAILURE;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("rrouter: runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let store = match open_store(&config, &ha) {
        Ok(store) => store,
        Err(e) => {
            eprintln!(
                "rrouter: {}",
                store_open_error(&config.db_path(), &config.data_dir, ha.store_backend, &e)
            );
            return ExitCode::FAILURE;
        }
    };
    match command {
        AdminCommand::ShowSetupCode => {
            let users_exist = match runtime.block_on(store.users_exist()) {
                Ok(exists) => exists,
                Err(e) => {
                    eprintln!(
                        "rrouter: cannot tell whether this instance has a user: {e}; the setup \
                         code is only for a fresh instance, so fix the database before trusting \
                         any code printed here"
                    );
                    return ExitCode::FAILURE;
                }
            };
            if users_exist {
                eprintln!(
                    "rrouter: this instance already has a user, so the setup code is gone; sign \
                     in to the dashboard, or set a new password with `rrouter admin \
                     reset-password <email>`"
                );
                return ExitCode::FAILURE;
            }
            let auth = Auth::load(&config.data_dir, false);
            match auth.code() {
                Some(code) => {
                    println!("{code}");
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!(
                        "rrouter: this instance has no user and no setup code to print; start \
                         `rrouter` with this data directory, and it prints a fresh code for the \
                         dashboard"
                    );
                    ExitCode::FAILURE
                }
            }
        }
        AdminCommand::Backup(path) => {
            let path = std::path::PathBuf::from(path);
            match runtime.block_on(store.backup_to(&path)) {
                Ok(()) => {
                    println!("Backup written to {}", path.display());
                    eprintln!(
                        "rrouter: {}",
                        master_key_guidance(&config, master_key_origin)
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("rrouter: backup failed: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        AdminCommand::ResetPassword(email) => {
            let user = match runtime.block_on(store.user_by_email(email)) {
                Ok(Some(user)) => user,
                Ok(None) => {
                    eprintln!("rrouter: no user with email {email}");
                    match runtime.block_on(store.users()) {
                        Err(e) => {
                            eprintln!("rrouter: cannot list the accounts on this instance: {e}")
                        }
                        Ok(users) if users.is_empty() => eprintln!(
                            "rrouter: this instance has no accounts yet; start `rrouter` and \
                             use the setup code it prints to create the first owner account"
                        ),
                        Ok(users) => {
                            eprintln!(
                                "rrouter: accounts on this instance; run this command again \
                                 with one of these addresses:"
                            );
                            for user in users.iter().take(10) {
                                eprintln!("  {}", user.email);
                            }
                            if users.len() > 10 {
                                eprintln!("  and {} more", users.len() - 10);
                            }
                        }
                    }
                    return ExitCode::FAILURE;
                }
                Err(e) => {
                    eprintln!("rrouter: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let password = &random_token()[..20];
            let hash = match hash_password(password) {
                Ok(hash) => hash,
                Err(e) => {
                    eprintln!("rrouter: {e}");
                    return ExitCode::FAILURE;
                }
            };
            if let Err(e) = runtime.block_on(store.set_user_password(user.id, &hash)) {
                eprintln!("rrouter: {e}");
                return ExitCode::FAILURE;
            }
            println!("New password for {}: {password}", user.email);
            println!("Every session for that account was signed out.");
            ExitCode::SUCCESS
        }
        AdminCommand::FreeModeImport(path) => free_mode_import(&runtime, &store, path),
        AdminCommand::FreeModeShow => free_mode_show(&runtime, &store),
    }
}

fn missing_database(config: &Config, ha: &rrouter_gateway::config::HaConfig) -> Option<String> {
    if ha.store_backend != rrouter_store::StoreBackendKind::Sqlite {
        return None;
    }
    let path = config.db_path();
    if !matches!(path.try_exists(), Ok(false)) {
        return None;
    }
    let shown = std::path::absolute(&path).unwrap_or(path);
    Some(format!(
        "no rrouter database at {}; opening it here would create a new, empty database that is \
         not the one your rrouter uses, so a setup code or a backup taken from it would be \
         wrong. Run this command from the folder rrouter was started in, or set \
         RROUTER_DATA_DIR to that instance's data directory; on a new install, start \
         `rrouter` first and it creates the database",
        shown.display()
    ))
}

fn store_open_error(
    db_path: &std::path::Path,
    data_dir: &std::path::Path,
    backend: rrouter_store::StoreBackendKind,
    problem: &str,
) -> String {
    let database = match backend {
        rrouter_store::StoreBackendKind::Postgres => {
            "the Postgres database behind RROUTER_DATABASE_URL".to_string()
        }
        rrouter_store::StoreBackendKind::Sqlite => format!("the database {}", db_path.display()),
    };
    if let Some((found, supported)) = schema_ahead(problem) {
        return format!(
            "cannot open {database}: it is at schema version {found}, which is newer than this \
             build supports ({supported}), and the upgrade that wrote it did not record this \
             build as compatible, so this build cannot read it; start that newer rrouter again, \
             or, to go back to this build instead, restore the backup taken before the upgrade: \
             {DOCS_BASE_URL}/DEPLOY.md#53-rollback-and-captured-bodies-schema-v63"
        );
    }
    match backend {
        rrouter_store::StoreBackendKind::Postgres => format!(
            "cannot reach Postgres: {problem}; check RROUTER_DATABASE_URL (not printed here \
             because it holds the password) and that the database accepts connections"
        ),
        rrouter_store::StoreBackendKind::Sqlite => format!(
            "cannot open the database {}: {problem}; check that RROUTER_DATA_DIR ({}) exists \
             and is writable by the user running rrouter",
            db_path.display(),
            data_dir.display()
        ),
    }
}

fn master_key_guidance(config: &Config, origin: Option<Origin>) -> String {
    let restore = format!("restore with the steps in {DOCS_BASE_URL}/DEPLOY.md#4-backups");
    match origin {
        Some(Origin::Env) => format!(
            "keep the value of RROUTER_MASTER_KEY with this backup: it decrypts the provider \
             credentials inside, and without it they are unrecoverable; {restore}"
        ),
        Some(Origin::File) => format!(
            "keep the master key your RROUTER_CONFIG names with this backup: it decrypts the \
             provider credentials inside, and without it they are unrecoverable; {restore}"
        ),
        _ => {
            let dir =
                std::path::absolute(&config.data_dir).unwrap_or_else(|_| config.data_dir.clone());
            format!(
                "copy {} with this backup: it decrypts the provider credentials inside, and \
                 neither file is usable without the other; {restore}",
                dir.join(rrouter_store::KEY_FILE_NAME).display()
            )
        }
    }
}

fn schema_ahead(problem: &str) -> Option<(i64, i64)> {
    let (_, rest) = problem.split_once("database schema version ")?;
    let (found, rest) = rest.split_once(" is newer than this build supports (")?;
    let (supported, _) = rest.split_once(')')?;
    Some((found.trim().parse().ok()?, supported.trim().parse().ok()?))
}

fn open_store(config: &Config, ha: &rrouter_gateway::config::HaConfig) -> Result<Store, String> {
    match ha.store_backend {
        rrouter_store::StoreBackendKind::Sqlite => {
            Store::open(&config.db_path(), config.master_key.clone()).map_err(|e| e.to_string())
        }
        rrouter_store::StoreBackendKind::Postgres => {
            let url = ha.database_url.as_deref().ok_or_else(|| {
                "RROUTER_STORE_BACKEND=postgres needs RROUTER_DATABASE_URL; set it to a \
                 postgres:// URL, or leave RROUTER_STORE_BACKEND unset for the default sqlite"
                    .to_string()
            })?;
            Store::open_postgres(url, config.master_key.clone(), ha.db_max_connections)
                .map_err(|e| e.to_string())
        }
    }
}

fn flag_name(argument: &str) -> Option<&str> {
    let name = argument.split_once('=').map_or(argument, |(name, _)| name);
    let body = name.strip_prefix("--")?;
    let named = !body.is_empty() && body.chars().all(|c| c.is_ascii_alphabetic() || c == '-');
    named.then_some(name)
}

fn admin_migrate_to_postgres(args: &[String]) -> ExitCode {
    let mut sqlite_path: Option<String> = None;
    let mut postgres_url: Option<String> = None;
    let mut master_key: Option<String> = std::env::var("RROUTER_MASTER_KEY")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--sqlite" if i + 1 < args.len() => {
                sqlite_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--postgres" if i + 1 < args.len() => {
                postgres_url = Some(args[i + 1].clone());
                i += 2;
            }
            "--master-key" if i + 1 < args.len() => {
                master_key = Some(args[i + 1].clone());
                i += 2;
            }
            other => {
                match flag_name(other) {
                    Some(name) => {
                        eprintln!("rrouter: unknown argument {name}");
                        if other.contains('=') {
                            eprintln!(
                                "--postgres and --master-key take their value after a space, \
                                 not after an equals sign"
                            );
                        }
                    }
                    None => eprintln!(
                        "rrouter: an argument in position {} was not expected",
                        i + 1
                    ),
                }
                eprintln!(
                    "usage: rrouter admin migrate-to-postgres --sqlite <path> --postgres <url> [--master-key <key>]"
                );
                return ExitCode::from(2);
            }
        }
    }
    let Some(sqlite_path) = sqlite_path else {
        eprintln!(
            "rrouter: --sqlite <path> is required: \
             `rrouter admin migrate-to-postgres --sqlite <path> --postgres <url>`"
        );
        return ExitCode::from(2);
    };
    let Some(postgres_url) = postgres_url.or_else(|| {
        std::env::var("RROUTER_DATABASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
    }) else {
        eprintln!(
            "rrouter: --postgres <url> (or RROUTER_DATABASE_URL) is required: \
             `rrouter admin migrate-to-postgres --sqlite <path> --postgres <url>`"
        );
        return ExitCode::from(2);
    };
    match rrouter_store::migrate_sqlite_to_postgres(
        std::path::Path::new(&sqlite_path),
        &postgres_url,
        master_key.as_deref(),
    ) {
        Ok(report) => {
            println!(
                "Migrated {} table(s) ({} rows) from {} to Postgres",
                report.tables.len(),
                report.total_rows,
                sqlite_path
            );
            let data_dir = std::path::Path::new(&sqlite_path)
                .parent()
                .map(|dir| dir.display().to_string())
                .filter(|dir| !dir.is_empty())
                .unwrap_or_else(|| ".".to_string());
            eprintln!(
                "rrouter: stop the instance that is using {sqlite_path} before switching, then \
                 start the gateway with RROUTER_STORE_BACKEND=postgres, RROUTER_DATABASE_URL and \
                 RROUTER_MASTER_KEY set to this same Postgres URL and this same key, and keep \
                 the SQLite folder {data_dir} until you have checked the move"
            );
            if report.total_rows == 0 {
                eprintln!(
                    "rrouter: no rows were copied: any rows already in Postgres were left as \
                     they are"
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rrouter: migrate-to-postgres failed: {e}");
            ExitCode::FAILURE
        }
    }
}

fn free_mode_import(runtime: &tokio::runtime::Runtime, store: &Store, path: &str) -> ExitCode {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            eprintln!(
                "rrouter: cannot read the free-mode document {path}: {e}; \
                 `admin free-mode import` takes the path of a free-mode JSON file"
            );
            return ExitCode::FAILURE;
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("rrouter: {path} is not JSON: {e}");
            return ExitCode::FAILURE;
        }
    };
    let catalog = match runtime.block_on(rrouter_gateway::provider_catalog::ProviderCatalog::load(
        store,
    )) {
        Ok(catalog) => catalog,
        Err(e) => {
            eprintln!("rrouter: load providers: {e}");
            return ExitCode::FAILURE;
        }
    };
    let document = match rrouter_gateway::free_mode::validate(&value, &catalog) {
        Ok(document) => document,
        Err(problem) => {
            eprintln!("rrouter: {}: {}", path, problem.message);
            for detail in &problem.details {
                eprintln!("  - {detail}");
            }
            eprintln!(
                "rrouter: fix the problems above and re-run; the document format is in \
                 {docs}/FREE_MODE.md",
                docs = DOCS_BASE_URL
            );
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(rrouter_gateway::free_mode::apply(store, &document)) {
        Ok(report) => {
            println!(
                "free-mode: {} provider(s), {} account(s) created, {} updated, {} disabled, \
                 {} model(s) seeded",
                report.providers, report.created, report.updated, report.disabled, report.models
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rrouter: free-mode import failed: {e}");
            ExitCode::FAILURE
        }
    }
}

fn free_mode_show(runtime: &tokio::runtime::Runtime, store: &Store) -> ExitCode {
    let config = match runtime.block_on(store.free_mode_config()) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("rrouter: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(config) = config else {
        println!("free-mode: nothing imported");
        return ExitCode::SUCCESS;
    };
    let models = runtime
        .block_on(store.list_free_models())
        .unwrap_or_default();
    let connections = runtime
        .block_on(store.list_connections(None))
        .unwrap_or_default();
    println!("free-mode: imported at {}", config.updated_at);
    println!(
        "routing: {}",
        serde_json::to_string(&config.routing).unwrap_or_else(|_| "{}".to_string())
    );
    let accounts: Vec<_> = connections
        .iter()
        .filter(|conn| conn.credentials.free_mode)
        .collect();
    println!("accounts: {}", accounts.len());
    for conn in accounts {
        println!(
            "  {} / {}  proxy={}  rpm={}  {}",
            conn.provider,
            conn.credentials
                .account_label
                .as_deref()
                .or(conn.name.as_deref())
                .unwrap_or("—"),
            conn.credentials
                .proxy_masked()
                .unwrap_or_else(|| "direct".to_string()),
            conn.credentials
                .free_rpm
                .map(|rpm| rpm.to_string())
                .unwrap_or_else(|| "none".to_string()),
            if conn.is_active { "active" } else { "inactive" },
        );
    }
    let free = models.iter().filter(|row| row.free).count();
    println!("models: {} ({} free)", models.len(), free);
    for row in &models {
        println!(
            "  {} / {}  {}  source={}",
            row.provider,
            row.model,
            if row.free { "free" } else { "paid" },
            row.source
        );
    }
    ExitCode::SUCCESS
}

fn probe_health(host: &str, port: u16, path: &str) -> std::io::Result<()> {
    use std::io::{Read, Write};
    use std::net::ToSocketAddrs;

    let addr = (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::other(format!("no address for {host}:{port}")))?;
    let mut stream = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes(),
    )?;
    let mut head = [0u8; 32];
    let n = stream.read(&mut head)?;
    let status = String::from_utf8_lossy(&head[..n]).to_string();
    if status.starts_with("HTTP/1.1 200") || status.starts_with("HTTP/1.0 200") {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "unexpected response: {}",
            status.lines().next().unwrap_or("<empty>")
        )))
    }
}

#[cfg(feature = "otel")]
type LogBase = tracing_subscriber::layer::Layered<
    Option<
        tracing_opentelemetry::OpenTelemetryLayer<
            tracing_subscriber::Registry,
            opentelemetry_sdk::trace::Tracer,
        >,
    >,
    tracing_subscriber::Registry,
>;
#[cfg(not(feature = "otel"))]
type LogBase = tracing_subscriber::Registry;

type LogLayer = Box<dyn tracing_subscriber::Layer<LogBase> + Send + Sync>;
type LogReload = tracing_subscriber::reload::Handle<LogLayer, LogBase>;

const CONFIG_POLL: Duration = Duration::from_secs(5);

fn log_layer(filter: &str, format: LogFormat, writer: &NonBlockingWriter) -> LogLayer {
    let env_filter = EnvFilter::try_new(filter).unwrap_or_else(|_| EnvFilter::new("rrouter=info"));
    match format {
        LogFormat::Text => Box::new(
            tracing_subscriber::fmt::layer()
                .with_target(false)
                .compact()
                .with_writer(writer.clone())
                .with_filter(env_filter),
        ),
        LogFormat::Json => Box::new(
            tracing_subscriber::fmt::layer()
                .with_target(false)
                .json()
                .with_writer(writer.clone())
                .with_filter(env_filter),
        ),
    }
}

fn init_tracing(
    filter: &str,
    format: LogFormat,
    writer: &NonBlockingWriter,
    #[cfg(feature = "otel")] otel: Option<&rrouter_gateway::telemetry::otel::Exporter>,
) -> LogReload {
    let (layer, handle) = tracing_subscriber::reload::Layer::new(log_layer(filter, format, writer));
    #[cfg(feature = "otel")]
    {
        tracing_subscriber::registry()
            .with(otel.map(rrouter_gateway::telemetry::otel::Exporter::layer))
            .with(layer)
            .with(rrouter_gateway::syslog::CaptureLayer)
            .init();
    }
    #[cfg(not(feature = "otel"))]
    {
        tracing_subscriber::registry()
            .with(layer)
            .with(rrouter_gateway::syslog::CaptureLayer)
            .init();
    }
    handle
}

fn spawn_config_reload(state: Arc<AppState>, log: LogReload, writer: NonBlockingWriter) {
    let path = std::env::var("RROUTER_CONFIG")
        .ok()
        .map(|path| path.trim().to_string())
        .filter(|path| !path.is_empty());
    #[cfg(unix)]
    let mut hangup: Option<tokio::signal::unix::Signal> =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();
    tokio::spawn(async move {
        let mut last_mtime = path.as_deref().and_then(file_mtime);
        loop {
            #[cfg(unix)]
            let signalled = match hangup.as_mut() {
                Some(signal) => tokio::select! {
                    _ = signal.recv() => true,
                    _ = tokio::time::sleep(CONFIG_POLL) => false,
                },
                None => {
                    tokio::time::sleep(CONFIG_POLL).await;
                    false
                }
            };
            #[cfg(not(unix))]
            let signalled = {
                tokio::time::sleep(CONFIG_POLL).await;
                false
            };

            if !signalled {
                let Some(path) = path.as_deref() else {
                    continue;
                };
                let mtime = file_mtime(path);
                if mtime.is_none() || mtime == last_mtime {
                    continue;
                }
                last_mtime = mtime;
            }

            let Some(path) = path.as_deref() else {
                tracing::warn!("SIGHUP received but RROUTER_CONFIG is not set; nothing to reload");
                continue;
            };
            match state.reload_from_file(std::path::Path::new(path)) {
                Ok(outcome) => {
                    if outcome.applied {
                        rrouter_gateway::probe::nudge_liveness_probe();
                    }
                    if outcome
                        .changed_fields()
                        .any(|field| field == "log_filter" || field == "log_format")
                    {
                        let layer = log_layer(
                            &outcome.config.log_filter,
                            outcome.config.log_format,
                            &writer,
                        );
                        if let Err(error) = log.reload(layer) {
                            tracing::warn!(
                                error = %error,
                                "could not apply log settings; keeping the previous subscriber"
                            );
                        }
                    }
                }
                Err(problem) => tracing::error!(
                    path,
                    error = %problem,
                    "configuration reload failed; keeping the running config"
                ),
            }
        }
    });
}

fn file_mtime(path: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
}

fn build_http_client(config: &Config) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(config.connect_timeout_secs))
        .pool_idle_timeout(Duration::from_secs(90))
        .build()
        .map_err(|e| format!("http client: {e}"))
}

#[cfg(not(feature = "otel"))]
fn run(
    config: Config,
    routing: RoutingSettings,
    ha: rrouter_gateway::config::HaConfig,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    let (writer, mut guard) = logging::writer(std::io::stdout(), logging::DEFAULT_QUEUE);
    let log = init_tracing(&config.log_filter, config.log_format, &writer);
    let result = runtime.block_on(serve(config, routing, ha, log, writer));
    guard.flush();
    result
}

#[cfg(feature = "otel")]
fn run(
    config: Config,
    routing: RoutingSettings,
    ha: rrouter_gateway::config::HaConfig,
    otel: Option<rrouter_gateway::config::OtelConfig>,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    let _entered = runtime.enter();
    let exporter = match otel {
        Some(settings) => Some(rrouter_gateway::telemetry::otel::Exporter::from_config(
            &settings,
        )?),
        None => None,
    };
    let (writer, mut guard) = logging::writer(std::io::stdout(), logging::DEFAULT_QUEUE);
    let log = init_tracing(
        &config.log_filter,
        config.log_format,
        &writer,
        exporter.as_ref(),
    );
    let result = runtime.block_on(async move {
        let result = serve(config, routing, ha, log, writer).await;
        if let Some(exporter) = exporter {
            let flushed = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = exporter.force_flush() {
                        tracing::warn!(error = %e, "OpenTelemetry flush failed");
                    }
                    if let Err(e) = exporter.shutdown() {
                        tracing::warn!(error = %e, "OpenTelemetry shutdown failed");
                    }
                }),
            )
            .await;
            if flushed.is_err() {
                tracing::warn!("OpenTelemetry shutdown timed out after 5s");
            }
        }
        result
    });
    guard.flush();
    result
}

async fn serve(
    config: Config,
    routing: RoutingSettings,
    ha: rrouter_gateway::config::HaConfig,
    log: LogReload,
    writer: NonBlockingWriter,
) -> Result<(), String> {
    for name in rrouter_gateway::config::unknown_env_vars() {
        tracing::warn!(variable = %name, "{}", unknown_env_message(&name));
    }
    for warning in rrouter_gateway::config::warnings(&config) {
        tracing::warn!("{warning}");
    }
    if let Some(problem) = remote_admin_problem(&config) {
        return Err(problem);
    }
    std::fs::create_dir_all(&config.data_dir).map_err(|e| {
        format!(
            "cannot create the data directory {}: {e}; rrouter keeps its database and key \
             material there, so set RROUTER_DATA_DIR to a directory the rrouter user can write",
            config.data_dir.display()
        )
    })?;
    let store = open_store(&config, &ha)
        .map_err(|e| store_open_error(&config.db_path(), &config.data_dir, ha.store_backend, &e))?;
    let address = config.socket_addr();
    let listener = tokio::net::TcpListener::bind(address).await.map_err(|e| {
        let next = match e.kind() {
            std::io::ErrorKind::AddrInUse => {
                "another process is listening there; stop the other rrouter, or set \
                 RROUTER_PORT to a free port"
            }
            std::io::ErrorKind::PermissionDenied => {
                "binding that address needs a privileged user; run as root or pick a port \
                 above 1023 with RROUTER_PORT"
            }
            _ => {
                "check that RROUTER_HOST is an address of this machine and that the port \
                 is free"
            }
        };
        format!("cannot listen on {address}: {e}; {next}")
    })?;
    let redis = match ha.redis_url.as_deref() {
        Some(url) => Some(
            rrouter_gateway::redis_coord::RedisCoord::connect(
                url,
                ha.redis_key_prefix.clone(),
                ha.replica_id.clone(),
                ha.redis_failure_policy,
            )
            .await?,
        ),
        None => None,
    };
    let users_exist = store
        .users_exist()
        .await
        .map_err(|e| format!("read users: {e}"))?;
    if let Err(e) = store.prune_ephemeral_sessions().await {
        tracing::warn!(error = %e, "could not prune non-persistent sessions");
    }

    let http = build_http_client(&config)?;
    let store = Arc::new(store);
    let providers = rrouter_gateway::provider_catalog::ProviderCatalog::load(&store)
        .await
        .map_err(|e| format!("load providers: {e}"))?;
    let planner = Arc::new(rrouter_router::Planner::with_free_rotation(
        rrouter_router::FreeRotation::new(),
    ));
    planner.set_lease_config(routing.lease_config());
    let refresher = match &redis {
        Some(coord) => Arc::new(rrouter_auth::Refresher::with_lock_provider(
            http.clone(),
            Arc::clone(coord) as Arc<dyn rrouter_auth::RefreshLockProvider>,
        )),
        None => Arc::new(rrouter_auth::Refresher::new(http.clone())),
    };
    let counters = match &redis {
        Some(coord) => rrouter_gateway::state::KeyCounters::with_redis(Arc::clone(coord)),
        None => Default::default(),
    };
    let state = Arc::new(AppState {
        refresher,
        planner,
        counters,
        providers: std::sync::RwLock::new(providers),
        ..AppState::new(
            store,
            http,
            rrouter_gateway::config::ConfigSnapshot::new(config.clone())
                .with_routing(routing)
                .with_ha(ha),
            rrouter_gateway::auth::Auth::load(&config.data_dir, users_exist),
        )
    });
    if let Some(coord) = &redis {
        state
            .dispatcher
            .breaker()
            .set_sync_hook(Some(coord.breaker_hook()));
        coord.spawn_breaker_sync(state.dispatcher.breaker_arc());
    }

    if let Err(e) = rrouter_gateway::settings::prime(&state).await {
        tracing::warn!(error = %e, "settings could not be primed; Token Saver defaults on");
    }

    match rrouter_gateway::routes::catalog::providers::migrate_legacy_custom_endpoints(&state).await
    {
        Ok(report) if report.migrated > 0 || report.skipped > 0 => tracing::info!(
            migrated = report.migrated,
            skipped = report.skipped,
            "legacy custom endpoints migrated to custom providers"
        ),
        Ok(_) => {}
        Err(error) => tracing::warn!(
            %error,
            "legacy custom-endpoint migration failed; it will retry on next start"
        ),
    }

    rrouter_gateway::maintenance::spawn_retention(&state);

    let liveness = {
        let probe_state = Arc::clone(&state);
        rrouter_gateway::probe::spawn_liveness_probe(&state, move |_config| {
            probe_state.health_probe_interval().unwrap_or_default()
        })
    };

    spawn_config_reload(Arc::clone(&state), log, writer);

    tracing::info!(
        "{BANNER} {} listening on http://{}{}",
        env!("CARGO_PKG_VERSION"),
        listener
            .local_addr()
            .map_err(|e| format!("bound address: {e}"))?,
        if config.require_api_key {
            " (api key required)"
        } else {
            ""
        }
    );

    let stop = Arc::new(tokio::sync::Notify::new());
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let mut webhooks = rrouter_gateway::webhooks::spawn_with_coord(
        Arc::clone(&state.store),
        state.http.clone(),
        Arc::clone(&stop),
        state.redis().cloned(),
    );
    let graceful = {
        let stop = Arc::clone(&stop);
        let running = Arc::clone(&state);
        async move {
            shutdown_signal().await;
            running.retention.stop();
            let _ = shutdown_tx.send(true);
            stop.notify_one();
            stop.notify_waiters();
        }
    };
    let header_timeout = state.header_read_timeout();
    let server = tokio::spawn(rrouter_gateway::edge::serve_connections(
        listener,
        app(Arc::clone(&state)),
        header_timeout,
        config.shutdown_grace_secs,
        shutdown_rx.clone(),
    ));

    let watchers = tokio::spawn(graceful);
    let result = serve_until_shutdown(
        async move {
            match server.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(e) => Err(format!("connection loop: {e}")),
            }
        },
        shutdown_rx,
        config.shutdown_grace_secs,
    )
    .await;
    stop.notify_one();
    watchers.abort();
    rrouter_gateway::shutdown_model_sync();
    if let Some(liveness) = liveness {
        liveness.abort();
    }
    let drain_bound = Duration::from_secs(config.shutdown_grace_secs.clamp(1, 10));
    if !state.drain_usage(drain_bound).await {
        tracing::warn!(
            bound_secs = drain_bound.as_secs(),
            "usage writer did not drain within the bound; exiting with rows still queued"
        );
    }
    if tokio::time::timeout(Duration::from_secs(2), &mut webhooks)
        .await
        .is_err()
    {
        webhooks.abort();
        tracing::warn!("webhook worker did not stop within 2s; aborted");
    }
    result.map_err(|e| format!("server: {e}"))?;
    tracing::info!("{BANNER} stopped");
    Ok(())
}

async fn wait_for_shutdown(stop: &mut tokio::sync::watch::Receiver<bool>) {
    if *stop.borrow_and_update() {
        return;
    }
    while stop.changed().await.is_ok() {
        if *stop.borrow_and_update() {
            return;
        }
    }
}

async fn serve_until_shutdown<F, E>(
    server: F,
    mut stop: tokio::sync::watch::Receiver<bool>,
    grace_secs: u64,
) -> std::result::Result<(), E>
where
    F: std::future::IntoFuture<Output = std::result::Result<(), E>>,
{
    let server = server.into_future();
    tokio::pin!(server);
    if grace_secs == 0 {
        return server.await;
    }
    tokio::select! {
        result = &mut server => result,
        () = wait_for_shutdown(&mut stop) => {
            match tokio::time::timeout(Duration::from_secs(grace_secs), &mut server).await {
                Ok(result) => result,
                Err(_) => {
                    tracing::warn!(
                        "shutdown grace of {grace_secs}s expired with requests still streaming; exiting"
                    );
                    Ok(())
                }
            }
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("shutdown signal received");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn grace_starts_at_the_signal_not_at_startup() {
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let (polled_tx, polled_rx) = tokio::sync::oneshot::channel();
        let handle = tokio::spawn(async move {
            serve_until_shutdown(
                async move {
                    let _ = polled_tx.send(());
                    std::future::pending::<Result<(), &'static str>>().await
                },
                stop_rx,
                1,
            )
            .await
        });

        polled_rx.await.expect("serving starts at startup");
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(
            !handle.is_finished(),
            "no signal yet: the server must keep running"
        );

        stop_tx.send(true).expect("send stop");
        let result = tokio::time::timeout(Duration::from_secs(3), handle)
            .await
            .expect("the drain is bounded by the grace period")
            .expect("join");
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn a_finished_server_exits_without_waiting() {
        let (_stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        tokio::time::timeout(
            Duration::from_secs(5),
            serve_until_shutdown(async { Ok::<(), &'static str>(()) }, stop_rx, 30),
        )
        .await
        .expect("a finished server must return without waiting for a signal")
        .expect("no error");
    }

    #[tokio::test]
    async fn pre_signaled_shutdown_is_not_missed() {
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        stop_tx.send(true).expect("send stop");
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            serve_until_shutdown(
                std::future::pending::<Result<(), &'static str>>(),
                stop_rx,
                1,
            ),
        )
        .await
        .expect("pre-signaled shutdown must trigger grace period immediately");
        assert!(result.is_ok());
    }

    #[test]
    fn a_postgres_database_from_a_newer_build_names_the_versions_and_the_way_back() {
        let message = store_open_error(
            std::path::Path::new("/var/lib/rrouter/rrouter.db"),
            std::path::Path::new("/var/lib/rrouter"),
            rrouter_store::StoreBackendKind::Postgres,
            "storage failure: database schema version 64 is newer than this build supports \
             (63); upgrade rrouter",
        );
        assert!(message.contains("Postgres"), "{message}");
        assert!(message.contains("schema version 64"), "{message}");
        assert!(
            message.contains("newer than this build supports (63)"),
            "{message}"
        );
        assert!(
            message.contains("start that newer rrouter again"),
            "{message}"
        );
        assert!(message.contains("restore the backup"), "{message}");
        assert!(
            message.contains("DEPLOY.md#53-rollback-and-captured-bodies-schema-v63"),
            "{message}"
        );
        assert!(!message.contains("RROUTER_DATA_DIR"), "{message}");
        assert!(!message.contains("rrouter.db"), "{message}");
    }

    #[test]
    fn an_older_database_keeps_the_settings_advice() {
        let message = store_open_error(
            std::path::Path::new("/var/lib/rrouter/rrouter.db"),
            std::path::Path::new("/var/lib/rrouter"),
            rrouter_store::StoreBackendKind::Sqlite,
            "storage failure: unable to open database file",
        );
        assert!(message.contains("/var/lib/rrouter/rrouter.db"), "{message}");
        assert!(message.contains("RROUTER_DATA_DIR"), "{message}");
        assert!(
            !message.contains("newer than this build supports"),
            "{message}"
        );
    }
}
