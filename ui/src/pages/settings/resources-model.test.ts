import assert from "node:assert/strict";
import { test } from "node:test";
import type { SystemResources } from "../../lib/api";
import {
  DISK_WARN_PERCENT,
  MEMORY_WARN_PERCENT,
  UNAVAILABLE,
  bytes,
  cores,
  coverageNotes,
  cpuFootnote,
  cpuHeadline,
  cpuSeries,
  databaseConnections,
  databaseName,
  databasePlacement,
  diskPercent,
  historyNote,
  historySeries,
  memoryHeadline,
  networkFootnote,
  networkHeadline,
  openFiles,
  percent,
  rankedTables,
  rate,
  redisLine,
  resourceFacts,
  resourceWarnings,
  sampleTimeMs,
  sampledLine,
  storageFolderLine,
  storageHeadline,
  tableLabel,
  tally,
  throttleAdvice,
} from "./resources-model";

function sample(overrides: Partial<SystemResources> = {}): SystemResources {
  return {
    sampled_at: 1_700_000_000,
    interval_secs: 10,
    scope: "container",
    cpu: { percent_of_limit: 14, cores_used: 0.07, limit_cores: 0.5, host_cores: 8, throttled_percent: 0 },
    memory: { used_bytes: 127_000_000, limit_bytes: 1_000_000_000, process_rss_bytes: 120_000_000, process_peak_bytes: 180_000_000 },
    network: { received_bytes_total: 1_200_000_000, sent_bytes_total: 380_000_000, received_per_sec: 12_300, sent_per_sec: 3_000 },
    disk_io: { read_per_sec: 4_000, written_per_sec: 900 },
    process: { uptime_secs: 90_061, threads: 18, open_files: 210, open_files_limit: 990, requests_in_flight: 2 },
    storage: {
      data_dir: { path: "/var/lib/rrouter", used_bytes: 2_300_000_000, disk_free_bytes: 29_000_000_000, disk_total_bytes: 40_000_000_000 },
      database: {
        backend: "postgres",
        total_bytes: 2_300_000_000,
        connections: 12,
        max_connections: 60,
        tables: [
          { name: "request_captures", bytes: 1_800_000_000, rows: 12_000 },
          { name: "capture_blocks", bytes: 400_000_000, rows: 31_000 },
          { name: "usage", bytes: 60_000_000, rows: 40_000 },
          { name: "attempts", bytes: 20_000_000, rows: 9_000 },
          { name: "audit_events", bytes: 2_000_000, rows: 400 },
        ],
      },
    },
    redis: null,
    history: [
      { at: 1_700_000_000, cpu_cores: 0.04, memory_bytes: 120_000_000, received_per_sec: 9_000, sent_per_sec: 2_000 },
      { at: 1_700_000_010, cpu_cores: 0.07, memory_bytes: 127_000_000, received_per_sec: 12_300, sent_per_sec: 3_000 },
    ],
    ...overrides,
  };
}

test("a missing figure is said in words, never drawn as zero", () => {
  assert.equal(bytes(null), UNAVAILABLE);
  assert.equal(bytes(undefined), UNAVAILABLE);
  assert.equal(rate(null), UNAVAILABLE);
  assert.equal(cores(null), UNAVAILABLE);
  assert.equal(percent(null), UNAVAILABLE);
  assert.equal(tally(null), UNAVAILABLE);
  assert.equal(bytes(0), "0 B");
});

test("sizes and rates read in the units an operator uses", () => {
  assert.equal(bytes(999), "999 B");
  assert.equal(bytes(1_500), "1.5 KB");
  assert.equal(bytes(512_000), "512 KB");
  assert.equal(bytes(127_000_000), "127 MB");
  assert.equal(bytes(1_000_000_000), "1 GB");
  assert.equal(bytes(2_300_000_000), "2.3 GB");
  assert.equal(rate(12_300), "12.3 KB/s");
  assert.equal(cores(0.0699), "0.07");
  assert.equal(cores(0.5), "0.5");
  assert.equal(cores(1), "1");
  assert.equal(cores(2), "2");
  assert.equal(cores(3.96), "3.96");
  assert.equal(cores(10), "10");
  assert.equal(cores(20), "20");
  assert.equal(cores(100), "100");
  assert.equal(percent(85.24), "85.2%");
  assert.equal(percent(5), "5%");
});

test("each headline says the figure and how much of the limit it is", () => {
  assert.deepEqual(cpuHeadline(sample().cpu), { value: "0.07", limit: "of 0.5 vCPU", percent: 14 });
  assert.deepEqual(cpuHeadline({ ...sample().cpu!, percent_of_limit: null }), {
    value: "0.07",
    limit: "of 0.5 vCPU",
    percent: 14,
  });
  assert.deepEqual(cpuHeadline({ ...sample().cpu!, limit_cores: null, percent_of_limit: null }), {
    value: "0.07",
    limit: "vCPU used, limit unknown",
    percent: null,
  });
  assert.equal(cpuHeadline(null).value, UNAVAILABLE);
  assert.deepEqual(memoryHeadline(sample().memory), { value: "127 MB", limit: "of 1 GB", percent: 12.7 });
  assert.deepEqual(memoryHeadline({ ...sample().memory!, limit_bytes: null }), {
    value: "127 MB",
    limit: "in use, limit unknown",
    percent: null,
  });
  assert.deepEqual(storageHeadline(sample().storage!.data_dir), {
    value: "11 GB",
    limit: "of 40 GB on the data volume",
    percent: 27.5,
  });
  assert.equal(storageFolderLine(sample().storage!.data_dir), "RRouter's data folder: 2.3 GB");
  assert.deepEqual(
    storageHeadline({ path: "/data", used_bytes: 412_000_000, disk_free_bytes: null, disk_total_bytes: null }),
    { value: "412 MB", limit: "in RRouter's data folder", percent: null },
  );
  assert.equal(
    storageFolderLine({ path: "/data", used_bytes: 412_000_000, disk_free_bytes: null, disk_total_bytes: null }),
    null,
  );
  assert.equal(storageHeadline(null).value, UNAVAILABLE);
  assert.equal(diskPercent(sample().storage!.data_dir), 27.5);
  assert.deepEqual(networkHeadline(sample().network), {
    value: "12.3 KB/s",
    limit: "received · 3 KB/s sent",
    percent: null,
  });
  assert.equal(networkHeadline(null).value, UNAVAILABLE);
  assert.equal(
    networkFootnote(sample().network),
    "1.2 GB received, 380 MB sent since this network came up",
  );
});

test("tables are named in plain words and the captured bodies count as one", () => {
  assert.equal(tableLabel("request_captures"), "Captured requests");
  assert.equal(tableLabel("capture_blocks"), "Captured requests");
  assert.equal(tableLabel("capture_block_orphans"), "Captured requests");
  assert.equal(tableLabel("usage"), "Request history");
  assert.equal(tableLabel("audit_events"), "Audit log");
  assert.equal(tableLabel("mystery_table"), "mystery_table");
  assert.equal(databaseName("postgres"), "Postgres");
  assert.equal(databaseName("sqlite"), "SQLite");
  assert.equal(databaseName(null), UNAVAILABLE);
  assert.equal(
    databasePlacement("postgres"),
    "The database lives in Postgres's own data directory, here or on another machine, and is reported separately from the storage figures.",
  );
  assert.equal(
    databasePlacement("sqlite"),
    "The database sits inside RRouter's data folder, so it is included in the storage figures.",
  );
  assert.equal(databasePlacement(null), null);

  const ranked = rankedTables(sample().storage!.database);
  assert.deepEqual(
    ranked.map((row) => row.label),
    ["Captured requests", "Request history", "Attempts", "Audit log"],
  );
  assert.equal(ranked[0]!.bytes, 2_200_000_000);
  assert.equal(ranked[0]!.rows, 12_000);
  assert.equal(Math.round(ranked[0]!.share!), 96);
  assert.equal(rankedTables(sample().storage!.database, 2).length, 2);
});

test("CPU throttle advice only ever names a limit above the current one", () => {
  assert.equal(
    throttleAdvice({ percent_of_limit: null, cores_used: null, limit_cores: null, host_cores: 8, throttled_percent: 9 }),
    "Raise the CPU limit for the container.",
  );
  assert.equal(
    throttleAdvice({ percent_of_limit: null, cores_used: null, limit_cores: 20, host_cores: 32, throttled_percent: 9 }),
    "Raise the CPU limit from 20 to 32 vCPU.",
  );
  assert.equal(
    throttleAdvice({ percent_of_limit: null, cores_used: null, limit_cores: 20, host_cores: 64, throttled_percent: 9 }),
    "Raise the CPU limit from 20 to 40 vCPU.",
  );
  assert.equal(
    throttleAdvice({ percent_of_limit: null, cores_used: null, limit_cores: 32, host_cores: 32, throttled_percent: 9 }),
    "The limit already covers all 32 cores on the host; the gateway is CPU-bound, not held back by the limit.",
  );
  assert.equal(
    throttleAdvice({ percent_of_limit: null, cores_used: null, limit_cores: 40, host_cores: 32, throttled_percent: 9 }),
    "The limit already covers all 32 cores on the host; the gateway is CPU-bound, not held back by the limit.",
  );
  assert.equal(
    throttleAdvice({ percent_of_limit: null, cores_used: null, limit_cores: 3.96, host_cores: 4, throttled_percent: 9 }),
    "Raise the CPU limit from 3.96 to 4 vCPU.",
  );

  for (const limit of [0.05, 0.1, 0.25, 0.5, 1, 1.5, 2, 4, 10, 20, 63]) {
    const advice = throttleAdvice({
      percent_of_limit: null,
      cores_used: null,
      limit_cores: limit,
      host_cores: 64,
      throttled_percent: 9,
    });
    const target = Number(/ to ([\d.]+) vCPU/.exec(advice)?.[1]);
    assert.ok(Number.isFinite(target), advice);
    assert.ok(target > limit, `${advice} for ${limit}`);
  }
});

test("a throttled gateway already at the host's cores is not blamed on its limit", () => {
  const atCeiling = resourceWarnings(
    sample({ cpu: { percent_of_limit: 100, cores_used: 8, limit_cores: 8, host_cores: 8, throttled_percent: 14 } }),
  ).find((warning) => warning.key === "cpu");
  assert.equal(atCeiling?.title, "The gateway has no CPU headroom");
  assert.doesNotMatch(atCeiling!.title, /limit is slowing/i);
  assert.match(atCeiling!.body, /14% of the sample window/);
  assert.match(atCeiling!.body, /already covers all 8 cores on the host/);
  assert.equal(
    atCeiling?.action,
    "The limit already covers all 8 cores on the host; the gateway is CPU-bound, not held back by the limit.",
  );

  const fractional = resourceWarnings(
    sample({ cpu: { percent_of_limit: 100, cores_used: 3.96, limit_cores: 3.96, host_cores: 4, throttled_percent: 21 } }),
  ).find((warning) => warning.key === "cpu");
  assert.equal(fractional?.title, "The CPU limit is slowing the gateway");
  assert.match(fractional!.body, /at 3\.96 vCPU/);
  assert.equal(fractional?.action, "Raise the CPU limit from 3.96 to 4 vCPU.");

  const headline = cpuHeadline({ percent_of_limit: 100, cores_used: 3.96, limit_cores: 4, host_cores: 4, throttled_percent: 21 });
  assert.equal(headline.value, "3.96");
  assert.equal(headline.limit, "of 4 vCPU");

  const unknownLimit = resourceWarnings(
    sample({ cpu: { percent_of_limit: null, cores_used: 4, limit_cores: null, host_cores: 8, throttled_percent: 14 } }),
  ).find((warning) => warning.key === "cpu");
  assert.equal(unknownLimit?.title, "The CPU limit is slowing the gateway");
  assert.equal(unknownLimit?.body, "The gateway was held back for 14% of the sample window.");
  assert.equal(unknownLimit?.action, "Raise the CPU limit for the container.");

  const unknownHost = resourceWarnings(
    sample({ cpu: { percent_of_limit: 100, cores_used: 0.5, limit_cores: 0.5, host_cores: null, throttled_percent: 14 } }),
  ).find((warning) => warning.key === "cpu");
  assert.equal(unknownHost?.title, "The CPU limit is slowing the gateway");
  assert.equal(unknownHost?.body, "The gateway was held back for 14% of the sample window, at 0.5 vCPU.");
  assert.doesNotMatch(unknownHost!.action, /cores on the host| from /);
  assert.equal(unknownHost?.action, "Raise the CPU limit for the container.");
  assert.equal(
    throttleAdvice({ percent_of_limit: 100, cores_used: 0.5, limit_cores: 0.5, host_cores: null, throttled_percent: 14 }),
    "Raise the CPU limit for the container.",
  );

  const hiddenHost = sample({ cpu: { percent_of_limit: 100, cores_used: 0.5, limit_cores: 0.5, host_cores: null, throttled_percent: 14 } });
  assert.equal(cpuFootnote(hiddenHost.cpu), "throttled 14% of the time");
  assert.equal(resourceFacts(hiddenHost).find((fact) => fact.label === "Cores on the host")?.value, UNAVAILABLE);
});

test("a full disk on Postgres does not blame Runtime's retention for it", () => {
  const full = { used_bytes: 3_990, disk_free_bytes: 10, disk_total_bytes: 4_000 };
  const diskAction = (backend: "postgres" | "sqlite") =>
    resourceWarnings(
      sample({
        storage: {
          data_dir: { path: "/data", ...full },
          database: { backend, total_bytes: 1, connections: 1, max_connections: 10, tables: [] },
        },
      }),
    ).find((warning) => warning.key === "disk");

  const postgres = diskAction("postgres");
  assert.equal(postgres?.action, "Move the data directory to a larger filesystem.");
  assert.match(postgres!.body, /10 B free of 4 KB/);
  assert.match(postgres!.body, /filesystem holding \/data/);
  assert.match(postgres!.body, /Postgres keeps its own data directory, here or on another machine/);

  const sqlite = diskAction("sqlite");
  assert.equal(sqlite?.action, "Shorten what Runtime keeps, or move the data directory to a larger filesystem.");
  assert.doesNotMatch(sqlite!.body, /Postgres/);
});

test("capture blocks add their size but never their row count", () => {
  const ranked = rankedTables({
    backend: "postgres",
    total_bytes: 2_400_000_000,
    connections: null,
    max_connections: null,
    tables: [
      { name: "capture_blocks", bytes: 400_000_000, rows: 31_000 },
      { name: "capture_block_orphans", bytes: 90_000_000, rows: 900 },
      { name: "request_captures", bytes: 1_800_000_000, rows: 12_000 },
      { name: "usage", bytes: 60_000_000, rows: 40_000 },
    ],
  });
  const captured = ranked[0]!;
  assert.equal(captured.label, "Captured requests");
  assert.equal(captured.bytes, 2_290_000_000);
  assert.equal(captured.rows, 12_000);
  assert.equal(ranked[1]!.rows, 40_000);
});

test("a Postgres row estimate that was never collected is not shown as a count", () => {
  const ranked = rankedTables({
    backend: "postgres",
    total_bytes: 10,
    connections: null,
    max_connections: null,
    tables: [{ name: "usage", bytes: 10, rows: -1 }],
  });
  assert.equal(ranked[0]!.rows, null);
});

test("a table with no size ranks last and keeps its own name", () => {
  const ranked = rankedTables({
    backend: "sqlite",
    total_bytes: 60_000_000,
    connections: null,
    max_connections: null,
    tables: [
      { name: "no_size", bytes: null, rows: 3 },
      { name: "usage", bytes: 60_000_000, rows: 400 },
    ],
  });
  assert.deepEqual(ranked.map((row) => row.label), ["Request history", "no_size"]);
  assert.equal(ranked[1]!.share, null);
  assert.deepEqual(rankedTables(null), []);
});

test("without a database total no table claims a share of it", () => {
  const ranked = rankedTables({
    backend: "postgres",
    total_bytes: null,
    connections: null,
    max_connections: null,
    tables: [
      { name: "request_captures", bytes: 900, rows: 1 },
      { name: "usage", bytes: 100, rows: 1 },
    ],
  });
  assert.deepEqual(
    ranked.map((row) => [row.label, row.share]),
    [
      ["Captured requests", null],
      ["Request history", null],
    ],
  );
});

test("warnings only fire where they matter, each with the next step", () => {
  assert.deepEqual(resourceWarnings(sample()), []);
  assert.deepEqual(resourceWarnings(undefined), []);

  const pressed = resourceWarnings(
    sample({
      memory: { used_bytes: 860_000_000, limit_bytes: 1_000_000_000, process_rss_bytes: null, process_peak_bytes: null },
      storage: {
        data_dir: { path: "/data", used_bytes: 35_000_000_000, disk_free_bytes: 5_000_000_000, disk_total_bytes: 40_000_000_000 },
        database: { backend: "postgres", total_bytes: 1, connections: 50, max_connections: 60, tables: [] },
      },
      cpu: { percent_of_limit: 120, cores_used: 0.6, limit_cores: 0.5, host_cores: 8, throttled_percent: 12 },
      process: { uptime_secs: 10, threads: 3, open_files: 810, open_files_limit: 990, requests_in_flight: 0 },
    }),
  );
  assert.deepEqual(pressed.map((warning) => warning.key), ["memory", "disk", "cpu", "files", "connections"]);
  for (const warning of pressed) {
    assert.ok(warning.title.length > 0);
    assert.ok(warning.action.length > 0);
  }
  assert.match(pressed[0]!.body, /860 MB of its 1 GB limit/);
  assert.equal(pressed[0]!.action, "Restart with a higher memory limit.");
  assert.match(pressed[1]!.body, /5 GB free of 40 GB/);
  assert.match(pressed[2]!.body, /12% of the sample window/);
  assert.equal(pressed[2]!.action, "Raise the CPU limit from 0.5 to 1 vCPU.");

  const throttledAtTwo = resourceWarnings(
    sample({ cpu: { percent_of_limit: 100, cores_used: 2.2, limit_cores: 2, host_cores: 8, throttled_percent: 9 } }),
  );
  const cpuWarning = throttledAtTwo.find((warning) => warning.key === "cpu");
  assert.equal(cpuWarning?.action, "Raise the CPU limit from 2 to 4 vCPU.");
  assert.ok(cpuWarning?.body.includes("at 2 vCPU"));

  const atTheLine = resourceWarnings(
    sample({
      memory: { used_bytes: MEMORY_WARN_PERCENT, limit_bytes: 100, process_rss_bytes: null, process_peak_bytes: null },
      storage: {
        data_dir: {
          path: "/data",
          used_bytes: 1,
          disk_free_bytes: (40 * (100 - DISK_WARN_PERCENT)),
          disk_total_bytes: 4000,
        },
        database: null,
      },
      cpu: { percent_of_limit: 100, cores_used: 0.5, limit_cores: 0.5, host_cores: 8, throttled_percent: 5 },
      process: { uptime_secs: 10, threads: 3, open_files: 800, open_files_limit: 1000, requests_in_flight: 0 },
    }),
  );
  assert.deepEqual(atTheLine, []);
});

test("the page says what the figures cover", () => {
  assert.deepEqual(coverageNotes(sample({ scope: "process" })), [
    "CPU, memory and disk reads and writes cover only the gateway process. Network traffic is the whole machine's.",
    "Free disk space is for the filesystem that holds the data directory, not for every disk on the machine.",
    "With several replicas, only the one that answered this page is shown.",
    "The database size and connection count come from Postgres itself, and the count includes every client on this database. Postgres keeps its data in its own directory, here or on another machine, so the database size is separate from the storage figures. Postgres's own CPU and memory are not visible to RRouter.",
  ]);
  assert.deepEqual(coverageNotes(sample({ scope: "container" })), [
    "Figures cover this container.",
    "Free disk space is for the filesystem that holds the data directory, not for every disk on the machine.",
    "With several replicas, only the one that answered this page is shown.",
    "The database size and connection count come from Postgres itself, and the count includes every client on this database. Postgres keeps its data in its own directory, here or on another machine, so the database size is separate from the storage figures. Postgres's own CPU and memory are not visible to RRouter.",
  ]);
  assert.deepEqual(coverageNotes(sample({ storage: null })), [
    "Figures cover this container.",
    "With several replicas, only the one that answered this page is shown.",
  ]);
  assert.deepEqual(coverageNotes(null), []);
});

test("history becomes a line of peaks, and an empty one says why", () => {
  assert.deepEqual(historySeries(null, "cpu_cores", cores), []);
  assert.deepEqual(historySeries([], "memory_bytes", bytes), []);
  assert.deepEqual(historySeries([sample().history![0]!], "cpu_cores", cores), []);

  const series = historySeries(
    [
      { at: 1_700_000_000, cpu_cores: 0.02, memory_bytes: 1, received_per_sec: 1, sent_per_sec: 1 },
      { at: 1_700_000_010, cpu_cores: 0.06, memory_bytes: 2, received_per_sec: 1, sent_per_sec: 1 },
      { at: 1_700_000_020, cpu_cores: 0.03, memory_bytes: 3, received_per_sec: 1, sent_per_sec: 1 },
      { at: 1_700_000_030, cpu_cores: 0.05, memory_bytes: 4, received_per_sec: 1, sent_per_sec: 1 },
    ],
    "cpu_cores",
    cores,
    2,
  );
  assert.deepEqual(series.map((point) => point.value), [0.06, 0.05]);
  assert.ok(series[0]!.tip.endsWith("· 0.06"));

  assert.deepEqual(
    historySeries(
      [
        { at: null, cpu_cores: 0.1, memory_bytes: null, received_per_sec: null, sent_per_sec: null },
        { at: 1_700_000_000, cpu_cores: null, memory_bytes: null, received_per_sec: null, sent_per_sec: null },
      ],
      "cpu_cores",
      cores,
    ),
    [],
  );

  assert.equal(historyNote([]), "History starts empty after a restart and fills in over the first hour.");
  assert.equal(historyNote(null), "History starts empty after a restart and fills in over the first hour.");
  assert.equal(historyNote(sample().history), null);
});

test("the CPU line is drawn against its limit, not as bare cores", () => {
  const history = [
    { at: 1_700_000_000, cpu_cores: 0.1, memory_bytes: null, received_per_sec: null, sent_per_sec: null },
    { at: 1_700_000_010, cpu_cores: 0.25, memory_bytes: null, received_per_sec: null, sent_per_sec: null },
  ];
  const atTheLimit = cpuSeries(history, 0.5);
  assert.deepEqual(atTheLimit.map((point) => point.value), [20, 50]);
  assert.ok(atTheLimit[1]!.tip.endsWith("50% of the limit (0.25 vCPU)"));

  const noLimit = cpuSeries(history, null);
  assert.deepEqual(noLimit.map((point) => point.value), [10, 25]);
  assert.ok(noLimit[1]!.tip.endsWith("0.25 vCPU"));
  assert.deepEqual(cpuSeries([], 0.5), []);
});

test("sample times are read as seconds, milliseconds or ISO alike", () => {
  assert.equal(sampleTimeMs(1_700_000_000), 1_700_000_000_000);
  assert.equal(sampleTimeMs(1_700_000_000_000), 1_700_000_000_000);
  assert.equal(sampleTimeMs("2023-11-14T22:13:20Z"), 1_700_000_000_000);
  assert.equal(sampleTimeMs(null), null);
  assert.equal(sampleTimeMs("not a date"), null);

  const line = sampledLine(sample());
  assert.ok(line!.startsWith("Sampled every 10 s"));
  assert.ok(line!.endsWith("for this container only"));
  assert.equal(sampledLine(null), undefined);
  assert.ok(sampledLine(sample({ scope: "process" }))!.endsWith("for this process only"));
});

test("small facts carry every number the page promises", () => {
  assert.equal(openFiles(sample().process), "210 of 990");
  assert.equal(openFiles(null), UNAVAILABLE);
  assert.equal(databaseConnections(sample().storage!.database), "12 of 60");
  assert.equal(redisLine(null), "Not connected");
  assert.equal(redisLine({ used_memory_bytes: 40_000_000, connected_clients: 3 }), "40 MB in use, 3 clients");

  const facts = resourceFacts(sample());
  assert.deepEqual(
    facts.map((fact) => fact.label),
    [
      "CPU limit",
      "Cores on the host",
      "CPU throttling",
      "Threads",
      "Open files",
      "Database connections",
      "Disk reads and writes",
      "Requests in flight",
      "Uptime",
      "Process memory",
      "Redis",
    ],
  );
  const value = (label: string) => facts.find((fact) => fact.label === label)?.value;
  assert.equal(value("CPU limit"), "0.5 vCPU");
  assert.equal(value("Cores on the host"), "8");
  assert.equal(value("Uptime"), "1 day, 1 h");
  assert.equal(value("Disk reads and writes"), "4 KB/s read · 900 B/s written");
  assert.equal(value("Process memory"), "120 MB now · 180 MB at peak");
  assert.equal(value("Redis"), "Not connected");

  const absent = resourceFacts(sample({ cpu: null, process: null, memory: null, disk_io: null }));
  assert.equal(absent.find((fact) => fact.label === "CPU limit")?.value, UNAVAILABLE);
  assert.equal(absent.find((fact) => fact.label === "Open files")?.value, UNAVAILABLE);
  assert.deepEqual(resourceFacts(null), []);
});
