use rrouter_store::{Store, SCHEMA_VERSION};
use uuid::Uuid;

const TEST_MASTER_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn pg_url() -> Option<String> {
    std::env::var("RROUTER_TEST_POSTGRES_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
}

struct PgTest {
    url: String,
    database: String,
    admin: String,
}

impl PgTest {
    fn new() -> Option<Self> {
        std::thread::spawn(Self::create).join().ok().flatten()
    }

    fn create() -> Option<Self> {
        let admin = pg_url()?;
        let database = format!("rrouter_compat_{}", Uuid::new_v4().simple());
        let mut client = postgres::Client::connect(&admin, postgres::NoTls).ok()?;
        client
            .batch_execute(&format!("CREATE DATABASE {database}"))
            .ok()?;
        let url = match admin.rfind('/') {
            Some(idx) => format!("{}/{database}", &admin[..idx]),
            None => admin.clone(),
        };
        Some(Self {
            url,
            database,
            admin,
        })
    }

    fn peer(&self) -> postgres::Client {
        postgres::Client::connect(&self.url, postgres::NoTls).expect("raw postgres")
    }

    fn drop_database(self) {
        let _ = std::thread::spawn(move || Self::drop_now(&self)).join();
    }

    fn drop_now(&self) {
        let Ok(mut client) = postgres::Client::connect(&self.admin, postgres::NoTls) else {
            return;
        };
        let _ = client.batch_execute(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.database
        ));
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

fn open(url: &str) -> Store {
    Store::open_postgres(url, Some(TEST_MASTER_KEY.to_string()), 2).expect("open postgres")
}

fn open_error(url: &str) -> String {
    match Store::open_postgres(url, Some(TEST_MASTER_KEY.to_string()), 2) {
        Ok(_) => panic!("the store must be refused"),
        Err(e) => e.to_string(),
    }
}

fn record(peer: &mut postgres::Client) -> (i64, i64) {
    let row = peer
        .query_one(
            "SELECT version, oldest_compatible FROM schema_version WHERE id = 1",
            &[],
        )
        .expect("schema_version row");
    (row.get(0), row.get(1))
}

#[test]
fn a_newer_database_with_a_compatible_record_reads_and_writes_at_its_version() {
    let Some(db) = PgTest::new() else {
        return;
    };
    let exec = runtime();
    let name = format!("before-{}", &Uuid::new_v4().to_string()[..8]);
    {
        let store = open(&db.url);
        exec.block_on(store.create_api_key(Some(&name)))
            .expect("seed");
        exec.block_on(store.drain()).expect("drain");
    }
    let mut peer = db.peer();
    peer.execute(
        "UPDATE schema_version SET version = $1 WHERE id = 1",
        &[&(SCHEMA_VERSION + 1)],
    )
    .expect("a newer build raised the version");

    let store = open(&db.url);
    assert!(
        exec.block_on(store.list_api_keys())
            .expect("read")
            .iter()
            .any(|key| key.name.as_deref() == Some(name.as_str())),
        "a row written before the upgrade still reads"
    );
    let (_, fresh) = exec
        .block_on(store.create_api_key(Some("after the upgrade")))
        .expect("write");
    exec.block_on(store.drain()).expect("drain");
    assert!(
        exec.block_on(store.get_api_key(fresh.id))
            .expect("read back")
            .is_some(),
        "a write at the newer version lands"
    );
    drop(store);

    assert_eq!(
        record(&mut peer),
        (SCHEMA_VERSION + 1, SCHEMA_VERSION),
        "opening must not move the version or the record"
    );
    db.drop_database();
}

#[test]
fn a_newer_database_that_records_no_compatibility_with_this_build_is_refused() {
    let Some(db) = PgTest::new() else {
        return;
    };
    drop(open(&db.url));
    let mut peer = db.peer();
    peer.execute(
        "UPDATE schema_version SET version = $1, oldest_compatible = $2 WHERE id = 1",
        &[&(SCHEMA_VERSION + 1), &(SCHEMA_VERSION + 1)],
    )
    .expect("a newer build that broke compatibility");

    let message = open_error(&db.url);
    assert!(
        message.contains(&format!(
            "newer than this build supports ({SCHEMA_VERSION})"
        )),
        "{message}"
    );
    assert!(
        message.contains(&format!(
            "records compatibility only back to {}",
            SCHEMA_VERSION + 1
        )),
        "{message}"
    );
    assert_eq!(
        record(&mut peer).0,
        SCHEMA_VERSION + 1,
        "refusal changes nothing"
    );
    db.drop_database();
}

#[test]
fn a_newer_database_without_a_record_is_refused() {
    let Some(db) = PgTest::new() else {
        return;
    };
    drop(open(&db.url));
    let mut peer = db.peer();
    peer.execute(
        "UPDATE schema_version SET version = $1, oldest_compatible = NULL WHERE id = 1",
        &[&(SCHEMA_VERSION + 1)],
    )
    .expect("a newer build that wrote no record");

    let message = open_error(&db.url);
    assert!(
        message.contains("carries no compatibility record"),
        "{message}"
    );
    db.drop_database();
}

#[test]
fn a_fresh_and_an_upgraded_database_both_record_the_oldest_compatible_schema() {
    let Some(db) = PgTest::new() else {
        return;
    };
    drop(open(&db.url));
    let mut peer = db.peer();
    assert_eq!(
        record(&mut peer),
        (SCHEMA_VERSION, SCHEMA_VERSION),
        "a fresh database records the oldest compatible schema"
    );
    peer.execute(
        "UPDATE schema_version SET version = 62, oldest_compatible = NULL WHERE id = 1",
        &[],
    )
    .expect("the old build's database");
    drop(peer);
    drop(open(&db.url));
    let mut peer = db.peer();
    assert_eq!(
        record(&mut peer),
        (SCHEMA_VERSION, SCHEMA_VERSION),
        "the upgrade writes the record"
    );
    db.drop_database();
}
