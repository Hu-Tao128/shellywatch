mod db;
mod metrics;

use metrics::{
    calc_cpu_usage, discover_containers, read_cpu_times, read_disks, read_load, read_memory,
    read_top_processes, CpuTimes, ProcRaw, SystemMetrics,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Response, Server};

const DB_PATH: &str = "monitor.db";
const HTML_UI: &str = include_str!("../index.html");
const MOUNTS: &[&str] = &["/", "/srv", "/var"];

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn collect_snapshot(
    prev_cpu: &mut CpuTimes,
    prev_procs: &mut HashMap<u32, ProcRaw>,
    prev_incus_cpu: &mut HashMap<String, u64>,
    elapsed_secs: f64,
) -> SystemMetrics {
    let curr_cpu = read_cpu_times();
    let total_diff = curr_cpu.total.saturating_sub(prev_cpu.total);
    let cpu_percent = calc_cpu_usage(*prev_cpu, curr_cpu);
    *prev_cpu = curr_cpu;

    let (ram_used_mb, ram_total_mb) = read_memory();
    let load_1m = read_load();
    let disks = read_disks(MOUNTS);
    let top_processes = read_top_processes(prev_procs, total_diff, elapsed_secs);
    let containers = discover_containers(prev_incus_cpu, elapsed_secs);

    SystemMetrics {
        cpu_percent,
        ram_used_mb,
        ram_total_mb,
        load_1m,
        disks,
        top_processes,
        containers,
    }
}

fn main() {
    let mut prev_cpu = read_cpu_times();
    let mut prev_procs = HashMap::new();
    let mut prev_incus_cpu = HashMap::new();
    let _ = read_top_processes(&mut prev_procs, 0, 0.0);
    thread::sleep(Duration::from_millis(300));

    let initial = collect_snapshot(&mut prev_cpu, &mut prev_procs, &mut prev_incus_cpu, 0.3);
    let latest_metrics = Arc::new(Mutex::new(initial));
    let bg_metrics = Arc::clone(&latest_metrics);

    thread::spawn(move || {
        let conn = db::init_db(DB_PATH).expect("Error iniciando SQLite");
        let mut ticks: u32 = 0;
        let mut last_tick = Instant::now();

        loop {
            thread::sleep(Duration::from_secs(15));
            let elapsed = last_tick.elapsed().as_secs_f64();
            last_tick = Instant::now();

            let snap = collect_snapshot(&mut prev_cpu, &mut prev_procs, &mut prev_incus_cpu, elapsed);
            let ts = now_unix();

            if ticks % 2 == 0 {
                let _ = db::insert_metric(
                    &conn,
                    ts,
                    snap.cpu_percent,
                    snap.ram_used_mb,
                    snap.ram_total_mb,
                    snap.load_1m,
                );
            }

            if let Ok(mut guard) = bg_metrics.lock() {
                *guard = snap;
            }

            ticks += 1;
            if ticks >= 240 {
                let _ = db::cleanup_old(&conn);
                ticks = 0;
            }
        }
    });

    let server = Server::http("0.0.0.0:8090").expect("No se pudo iniciar el servidor en :8090");
    println!("shellywatch activo en http://0.0.0.0:8090");

    for request in server.incoming_requests() {
        let full_url = request.url().to_string();
        let (path, query) = full_url.split_once('?').unwrap_or((&full_url, ""));

        match path {
            "/" => {
                let header = Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap();
                let _ = request.respond(Response::from_string(HTML_UI).with_header(header));
            }
            "/api/now" => {
                let json = if let Ok(guard) = latest_metrics.lock() {
                    serde_json::to_string(&*guard).unwrap_or_else(|_| "{}".into())
                } else {
                    "{}".into()
                };
                let header = Header::from_bytes("Content-Type", "application/json").unwrap();
                let _ = request.respond(Response::from_string(json).with_header(header));
            }
            "/api/history" => {
                let range = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("range="))
                    .unwrap_or("24h");
                let history = db::get_history(DB_PATH, range).unwrap_or_default();
                let json = serde_json::to_string(&history).unwrap_or_else(|_| "[]".into());
                let header = Header::from_bytes("Content-Type", "application/json").unwrap();
                let _ = request.respond(Response::from_string(json).with_header(header));
            }
            _ => {
                let _ = request.respond(Response::from_string("404").with_status_code(404));
            }
        }
    }
}
