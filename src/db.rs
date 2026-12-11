use rusqlite::{params, Connection, Result};
use serde::Serialize;

#[derive(Serialize)]
pub struct HistoryPoint {
    pub ts: i64,
    pub cpu: f64,
    pub ram_used: u64,
    pub ram_total: u64,
    pub load: f64,
}

pub fn init_db(path: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -512;
         CREATE TABLE IF NOT EXISTS metrics (
             ts INTEGER PRIMARY KEY,
             cpu REAL NOT NULL,
             ram_used INTEGER NOT NULL,
             ram_total INTEGER NOT NULL,
             load REAL NOT NULL
         );",
    )?;
    Ok(conn)
}

pub fn insert_metric(
    conn: &Connection,
    ts: i64,
    cpu: f64,
    ram_used: u64,
    ram_total: u64,
    load: f64,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO metrics (ts, cpu, ram_used, ram_total, load) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![ts, cpu, ram_used, ram_total, load],
    )?;
    Ok(())
}

pub fn cleanup_old(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM metrics WHERE ts < strftime('%s','now') - 604800",
        [],
    )?;
    Ok(())
}

pub fn get_history(path: &str, range: &str) -> Result<Vec<HistoryPoint>> {
    let conn = Connection::open(path)?;

    // (ventana_segundos, intervalo_agrupacion_segundos)
    let (window, bucket) = match range {
        "1h" => (3600, 30),
        "6h" => (21600, 120),
        "7d" => (604800, 900),
        _ => (86400, 300), // 24h por defecto (agrupado cada 5 min)
    };

    let sql = format!(
        "SELECT (ts / {bucket}) * {bucket} AS bucket_ts,
                ROUND(AVG(cpu), 1),
                CAST(AVG(ram_used) AS INTEGER),
                MAX(ram_total),
                ROUND(AVG(load), 2)
         FROM metrics
         WHERE ts >= strftime('%s','now') - {window}
         GROUP BY bucket_ts
         ORDER BY bucket_ts ASC"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok(HistoryPoint {
            ts: row.get(0)?,
            cpu: row.get(1)?,
            ram_used: row.get(2)?,
            ram_total: row.get(3)?,
            load: row.get(4)?,
        })
    })?;

    let mut history = Vec::new();
    for item in rows.flatten() {
        history.push(item);
    }
    Ok(history)
}
