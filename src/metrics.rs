use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::process::Command;

#[derive(Clone, Copy, Default)]
pub struct CpuTimes {
    pub active: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Default)]
pub struct ProcRaw {
    pub cpu_ticks: u64,
    pub io_bytes: u64,
}

#[derive(Serialize, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f64,
    pub ram_mb: f64,
    pub disk_kbs: f64,
}

#[derive(Serialize, Clone)]
pub struct ContainerInfo {
    pub runtime: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub unhealthy: bool,
    pub host_port: Option<String>,
    pub cpu: String,
    pub mem: String,
    pub net_or_ip: String,
}

#[derive(Serialize, Clone)]
pub struct DiskInfo {
    pub mount: String,
    pub used_gb: f64,
    pub total_gb: f64,
    pub percent: f64,
}

#[derive(Serialize, Clone)]
pub struct SystemMetrics {
    pub cpu_percent: f64,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub load_1m: f64,
    pub disks: Vec<DiskInfo>,
    pub top_processes: Vec<ProcessInfo>,
    pub containers: Vec<ContainerInfo>,
}

pub fn read_cpu_times() -> CpuTimes {
    let content = fs::read_to_string("/proc/stat").unwrap_or_default();
    if let Some(line) = content.lines().next() {
        let parts: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .filter_map(|v| v.parse().ok())
            .collect();

        if parts.len() >= 4 {
            let idle = parts[3] + parts.get(4).unwrap_or(&0);
            let total: u64 = parts.iter().sum();
            return CpuTimes {
                active: total.saturating_sub(idle),
                total,
            };
        }
    }
    CpuTimes::default()
}

pub fn calc_cpu_usage(prev: CpuTimes, curr: CpuTimes) -> f64 {
    let total_diff = curr.total.saturating_sub(prev.total);
    let active_diff = curr.active.saturating_sub(prev.active);
    if total_diff == 0 {
        0.0
    } else {
        ((active_diff as f64 / total_diff as f64) * 1000.0).round() / 10.0
    }
}

pub fn read_memory() -> (u64, u64) {
    let content = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut total_kb = 0;
    let mut avail_kb = 0;

    for line in content.lines() {
        if line.starts_with("MemTotal:") {
            total_kb = extract_kb(line);
        } else if line.starts_with("MemAvailable:") {
            avail_kb = extract_kb(line);
        }
    }

    let used_mb = total_kb.saturating_sub(avail_kb) / 1024;
    let total_mb = total_kb / 1024;
    (used_mb, total_mb)
}

fn extract_kb(line: &str) -> u64 {
    line.split_whitespace()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

pub fn read_load() -> f64 {
    let content = fs::read_to_string("/proc/loadavg").unwrap_or_default();
    content
        .split_whitespace()
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0)
}

pub fn read_disks(mounts: &[&str]) -> Vec<DiskInfo> {
    let mut result = Vec::new();
    for &mount in mounts {
        if let Ok(output) = Command::new("df").args(["-B1", mount]).output() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(line) = stdout.lines().nth(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 4 {
                    let total: f64 = cols[1].parse().unwrap_or(0.0);
                    let used: f64 = cols[2].parse().unwrap_or(0.0);
                    if total > 0.0 {
                        let gb = 1_073_741_824.0;
                        result.push(DiskInfo {
                            mount: mount.to_string(),
                            used_gb: (used / gb * 10.0).round() / 10.0,
                            total_gb: (total / gb * 10.0).round() / 10.0,
                            percent: ((used / total) * 1000.0).round() / 10.0,
                        });
                    }
                }
            }
        }
    }
    result
}

pub fn read_top_processes(
    prev_map: &mut HashMap<u32, ProcRaw>,
    total_cpu_diff: u64,
    elapsed_secs: f64,
) -> Vec<ProcessInfo> {
    let mut next_map = HashMap::new();
    let mut procs = Vec::new();
    let num_cpus = std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0);

    let entries = match fs::read_dir("/proc") {
        Ok(e) => e,
        Err(_) => return procs,
    };

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let pid: u32 = match fname.to_string_lossy().parse() {
            Ok(p) => p,
            Err(_) => continue,
        };

        let stat_str = match fs::read_to_string(format!("/proc/{}/stat", pid)) {
            Ok(s) => s,
            Err(_) => continue,
        };

        let open_paren = match stat_str.find('(') {
            Some(i) => i,
            None => continue,
        };
        let close_paren = match stat_str.rfind(')') {
            Some(i) => i,
            None => continue,
        };

        let name = stat_str[open_paren + 1..close_paren].to_string();
        let after_comm: Vec<&str> = stat_str[close_paren + 2..].split_whitespace().collect();
        if after_comm.len() < 13 {
            continue;
        }

        let utime: u64 = after_comm[11].parse().unwrap_or(0);
        let stime: u64 = after_comm[12].parse().unwrap_or(0);
        let cpu_ticks = utime + stime;

        let mut ram_kb: u64 = 0;
        if let Ok(status_str) = fs::read_to_string(format!("/proc/{}/status", pid)) {
            for line in status_str.lines() {
                if line.starts_with("VmRSS:") {
                    ram_kb = extract_kb(line);
                    break;
                }
            }
        }

        let mut io_bytes: u64 = 0;
        if let Ok(io_str) = fs::read_to_string(format!("/proc/{}/io", pid)) {
            for line in io_str.lines() {
                if line.starts_with("read_bytes:") || line.starts_with("write_bytes:") {
                    io_bytes += extract_kb(line);
                }
            }
        }

        let prev = prev_map.get(&pid).copied().unwrap_or_default();
        let cpu_percent = if total_cpu_diff > 0 && prev.cpu_ticks > 0 {
            let tick_diff = cpu_ticks.saturating_sub(prev.cpu_ticks);
            ((tick_diff as f64 / total_cpu_diff as f64) * 100.0 * num_cpus * 10.0).round() / 10.0
        } else {
            0.0
        };

        let disk_kbs = if elapsed_secs > 0.0 && prev.io_bytes > 0 {
            let byte_diff = io_bytes.saturating_sub(prev.io_bytes);
            ((byte_diff as f64 / 1024.0 / elapsed_secs) * 10.0).round() / 10.0
        } else {
            0.0
        };

        next_map.insert(pid, ProcRaw { cpu_ticks, io_bytes });

        if ram_kb > 0 || cpu_percent > 0.0 || disk_kbs > 0.0 {
            procs.push(ProcessInfo {
                pid,
                name,
                cpu_percent,
                ram_mb: ((ram_kb as f64 / 1024.0) * 10.0).round() / 10.0,
                disk_kbs,
            });
        }
    }

    *prev_map = next_map;

    procs.sort_by(|a, b| {
        let score_a = a.cpu_percent * 2.0 + (a.ram_mb / 50.0) + (a.disk_kbs / 100.0);
        let score_b = b.cpu_percent * 2.0 + (b.ram_mb / 50.0) + (b.disk_kbs / 100.0);
        score_b
            .partial_cmp(&score_a)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    procs.truncate(15);
    procs
}

fn extract_host_port(ports_str: &str) -> Option<String> {
    // Busca mapeos como "0.0.0.0:8081->80/tcp" y extrae "8081"
    for part in ports_str.split(',') {
        if let Some((host_side, _)) = part.trim().split_once("->") {
            if let Some((_, port)) = host_side.rsplit_once(':') {
                let first_port = port.split('-').next().unwrap_or(port);
                if first_port.chars().all(|c| c.is_ascii_digit()) && !first_port.is_empty() {
                    return Some(first_port.to_string());
                }
            }
        }
    }
    None
}

pub fn discover_containers(
    prev_incus_cpu: &mut HashMap<String, u64>,
    elapsed_secs: f64,
) -> Vec<ContainerInfo> {
    let mut list = Vec::new();

    let mut coolify_names = HashSet::new();
    if let Ok(out) = Command::new("docker")
        .args([
            "ps",
            "-a",
            "--filter",
            "label=coolify.managed=true",
            "--format",
            "{{.Names}}",
        ])
        .output()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                coolify_names.insert(trimmed.to_string());
            }
        }
    }

    let mut stats_map: HashMap<String, (String, String, String)> = HashMap::new();
    if let Ok(out) = Command::new("docker")
        .args([
            "stats",
            "--no-stream",
            "--format",
            "{{.Name}}|{{.CPUPerc}}|{{.MemUsage}}|{{.NetIO}}",
        ])
        .output()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let parts: Vec<&str> = line.split('|').collect();
            if parts.len() == 4 {
                stats_map.insert(
                    parts[0].trim().to_string(),
                    (
                        parts[1].trim().to_string(),
                        parts[2].trim().to_string(),
                        parts[3].trim().to_string(),
                    ),
                );
            }
        }
    }

    if let Ok(out) = Command::new("docker")
        .args([
            "ps",
            "-a",
            "--format",
            "{{.Names}}|{{.Image}}|{{.Status}}|{{.Ports}}",
        ])
        .output()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let parts: Vec<&str> = line.split('|').collect();
            if parts.len() == 4 {
                let name = parts[0].trim().to_string();
                let raw_image = parts[1].trim();
                // Acortar tag SHA largo de imágenes generadas por Coolify
                let image = raw_image
                    .split(':')
                    .next()
                    .unwrap_or(raw_image)
                    .rsplit('/')
                    .next()
                    .unwrap_or(raw_image)
                    .to_string();
                let status = parts[2].trim().to_string();
                let ports = parts[3].trim();

                let runtime = if coolify_names.contains(&name) || name.contains("coolify") {
                    "Coolify"
                } else {
                    "Docker"
                };

                let (cpu, mem, net) = stats_map
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| ("0.0%".into(), "--".into(), "--".into()));

                list.push(ContainerInfo {
                    runtime: runtime.to_string(),
                    name,
                    image,
                    unhealthy: status.contains("unhealthy"),
                    status,
                    host_port: extract_host_port(ports),
                    cpu,
                    mem,
                    net_or_ip: net,
                });
            }
        }
    }

    // Incus con cálculo real de CPU (cgroups v2) y RAM
    let mut next_incus_cpu = HashMap::new();
    if let Ok(out) = Command::new("incus")
        .args(["list", "--format", "csv", "-c", "ns4"])
        .output()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let cols: Vec<&str> = line.split(',').collect();
            if cols.len() >= 2 {
                let name = cols[0].trim().to_string();
                let status = cols[1].trim().to_string();
                let ip = cols
                    .get(2)
                    .unwrap_or(&"")
                    .split_whitespace()
                    .next()
                    .unwrap_or("--")
                    .to_string();

                let (cpu, mem) = if status == "RUNNING" {
                    let mem_str = read_incus_cgroup_mem(&name).unwrap_or_else(|| "--".into());
                    let cpu_str = if let Some(usec) = read_incus_cgroup_cpu_usec(&name) {
                        next_incus_cpu.insert(name.clone(), usec);
                        if let Some(&prev_usec) = prev_incus_cpu.get(&name) {
                            if elapsed_secs > 0.0 && usec >= prev_usec {
                                let pct = ((usec - prev_usec) as f64 / (elapsed_secs * 1_000_000.0)) * 100.0;
                                format!("{:.1}%", pct)
                            } else {
                                "0.0%".into()
                            }
                        } else {
                            "0.0%".into()
                        }
                    } else {
                        "--".into()
                    };
                    (cpu_str, mem_str)
                } else {
                    ("--".into(), "--".into())
                };

                list.push(ContainerInfo {
                    runtime: "Incus".to_string(),
                    name,
                    image: "incus".to_string(),
                    unhealthy: false,
                    status,
                    host_port: None,
                    cpu,
                    mem,
                    net_or_ip: ip,
                });
            }
        }
    }
    *prev_incus_cpu = next_incus_cpu;

    // Ordenar: primero los que tienen puerto expuesto o unhealthy, luego alfabético
    list.sort_by(|a, b| {
        b.unhealthy
            .cmp(&a.unhealthy)
            .then_with(|| b.host_port.is_some().cmp(&a.host_port.is_some()))
            .then_with(|| a.name.cmp(&b.name))
    });

    list
}

fn read_incus_cgroup_mem(name: &str) -> Option<String> {
    let path = format!("/sys/fs/cgroup/lxc.payload.{}/memory.current", name);
    let raw = fs::read_to_string(path).ok()?;
    let bytes: f64 = raw.trim().parse().ok()?;
    Some(format!("{:.1} MiB", bytes / 1_048_576.0))
}

fn read_incus_cgroup_cpu_usec(name: &str) -> Option<u64> {
    let path = format!("/sys/fs/cgroup/lxc.payload.{}/cpu.stat", name);
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        if let Some(val) = line.strip_prefix("usage_usec ") {
            return val.trim().parse().ok();
        }
    }
    None
}
