//! Hardware sampling for the monitor page: GPU through `nvidia-smi`, CPU through `sysinfo`.
//!
//! One background task samples every five seconds and keeps a short history.  A machine without
//! `nvidia-smi` (no NVIDIA driver, or a service context) simply reports no GPU numbers.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use sysinfo::System;

const HISTORY: usize = 60;
const INTERVAL: Duration = Duration::from_secs(5);
const SPEED_HISTORY: usize = 60;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Sample {
    pub at: f64,
    /// GPU busy percentage.
    pub gpu_util: Option<f64>,
    /// Bytes in use / total.
    pub gpu_mem_used: Option<f64>,
    pub gpu_mem_total: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub gpu_power: Option<f64>,
    pub gpu_power_limit: Option<f64>,
    /// System RAM in bytes.
    pub ram_used: Option<f64>,
    pub ram_total: Option<f64>,
    /// PCIe traffic in MB/s, from `nvidia-smi dmon -s t` (one second of counting).
    pub gpu_pcie_rx_mb: Option<f64>,
    pub gpu_pcie_tx_mb: Option<f64>,
    pub gpu_pcie_gen: Option<u32>,
    pub gpu_pcie_gen_max: Option<u32>,
    pub gpu_pcie_width: Option<u32>,
    pub gpu_pcie_width_max: Option<u32>,
    pub cpu: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StaticInfo {
    pub gpu_name: Option<String>,
    pub vram_mb: Option<u64>,
    pub cpu_name: Option<String>,
    pub cores: Option<usize>,
    pub threads: Option<usize>,
    /// Why there are no GPU numbers (no NVIDIA driver, a container, an AMD card).
    pub gpu_note: Option<String>,
}

#[derive(Default)]
struct SpeedHistory {
    last: f64,
    tok_s: VecDeque<Option<f64>>,
    prefill_tok_s: VecDeque<Option<f64>>,
}

#[derive(Default)]
pub struct Hardware {
    latest: Mutex<Sample>,
    history: Mutex<VecDeque<Sample>>,
    speed: Mutex<SpeedHistory>,
    static_info: Mutex<StaticInfo>,
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `nvidia-smi --query-gpu=... --format=csv,noheader,nounits` → one sample.
async fn sample_gpu() -> Option<(Sample, String, u64)> {
    let out = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::process::Command::new("nvidia-smi")
            .args([
                "--query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit,name,pcie.link.gen.current,pcie.link.gen.max,pcie.link.width.current,pcie.link.width.max",
                "--format=csv,noheader,nounits",
            ])
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?;
    let f: Vec<&str> = line.split(',').map(str::trim).collect();
    if f.len() < 7 {
        return None;
    }
    let num = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok());
    let int = |i: usize| f.get(i).and_then(|v| v.parse::<u32>().ok());
    let sample = Sample {
        at: now(),
        gpu_util: num(0),
        gpu_mem_used: num(1).map(|mb| mb * 1024.0 * 1024.0),
        gpu_mem_total: num(2).map(|mb| mb * 1024.0 * 1024.0),
        gpu_temp: num(3),
        gpu_power: num(4),
        gpu_power_limit: num(5),
        gpu_pcie_gen: int(7),
        gpu_pcie_gen_max: int(8),
        gpu_pcie_width: int(9),
        gpu_pcie_width_max: int(10),
        cpu: None,
        ..Sample::default()
    };
    let vram_mb = num(2).map(|v| v as u64);
    Some((sample, f[6].to_string(), vram_mb.unwrap_or(0)))
}

/// `nvidia-smi dmon -s t -c 1`: one second of PCIe traffic, `(rx, tx)` in MB/s.
async fn sample_pcie() -> Option<(f64, f64)> {
    let out = tokio::time::timeout(
        Duration::from_secs(4),
        tokio::process::Command::new("nvidia-smi")
            .args(["dmon", "-s", "t", "-c", "1", "--format=csv"])
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // "#gpu, rxpci, txpci" / "#Idx, MB/s, MB/s" / " 0, 123, 45"
    let line = text.lines().rev().find(|l| {
        let l = l.trim();
        !l.is_empty() && !l.starts_with('#') && l.split(',').count() >= 3
    })?;
    let f: Vec<f64> = line.split(',').filter_map(|v| v.trim().parse().ok()).collect();
    if f.len() < 3 {
        return None;
    }
    Some((f[1], f[2]))
}

pub fn start() -> Arc<Hardware> {
    let hw = Arc::new(Hardware::default());
    {
        let mut st = hw.static_info.lock().unwrap_or_else(|e| e.into_inner());
        st.threads = std::thread::available_parallelism().ok().map(|n| n.get());
    }
    let task = Arc::clone(&hw);
    tokio::spawn(async move {
        let mut system = match System::new() {
            Ok(s) => s,
            Err(_) => return,
        };
        system.refresh_cpu_all();
        let mut first = true;
        loop {
            let mut sample = match sample_gpu().await {
                Some((s, name, vram_mb)) => {
                    let mut st = task.static_info.lock().unwrap_or_else(|e| e.into_inner());
                    if st.gpu_name.is_none() {
                        st.gpu_name = Some(name);
                        st.vram_mb = Some(vram_mb);
                    }
                    s
                }
                None => {
                    let mut st = task.static_info.lock().unwrap_or_else(|e| e.into_inner());
                    if st.gpu_name.is_none() && st.gpu_note.is_none() {
                        st.gpu_note = Some("nvidia-smi did not answer".to_string());
                    }
                    Sample {
                        at: now(),
                        ..Sample::default()
                    }
                }
            };

            if let Some((rx, tx)) = sample_pcie().await {
                sample.gpu_pcie_rx_mb = Some(rx);
                sample.gpu_pcie_tx_mb = Some(tx);
            }

            system.refresh_cpu_all();
            system.refresh_memory();
            let cpu = system.global_cpu_usage() as f64;
            sample.cpu = Some(cpu);
            sample.ram_used = Some(system.used_memory() as f64);
            sample.ram_total = Some(system.total_memory() as f64);
            if first {
                first = false;
                let brand = system
                    .cpus()
                    .first()
                    .map(|c| c.brand().trim().to_string())
                    .filter(|b| !b.is_empty())
                    .unwrap_or_else(|| "CPU".to_string());
                let mut st = task.static_info.lock().unwrap_or_else(|e| e.into_inner());
                if st.cpu_name.is_none() {
                    st.cpu_name = Some(brand);
                }
                if st.cores.is_none() {
                    st.cores = System::physical_core_count().ok();
                }
            }

            {
                let mut latest = task.latest.lock().unwrap_or_else(|e| e.into_inner());
                *latest = sample.clone();
            }
            {
                let mut history = task.history.lock().unwrap_or_else(|e| e.into_inner());
                history.push_back(sample);
                while history.len() > HISTORY {
                    history.pop_front();
                }
            }
            tokio::time::sleep(INTERVAL).await;
        }
    });
    hw
}

impl Hardware {
    pub fn latest(&self) -> Sample {
        self.latest.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn static_info(&self) -> StaticInfo {
        self.static_info.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Add one decode/prefill sample for the Monitor's sparklines, at most every five seconds.
    /// The sample comes from the page's own poll, so the sparklines cover what someone watched.
    pub fn record_speed(&self, tok_s: Option<f64>, prefill_tok_s: Option<f64>) {
        let at = now();
        let mut speed = self.speed.lock().unwrap_or_else(|e| e.into_inner());
        if at - speed.last < INTERVAL.as_secs_f64() {
            return;
        }
        speed.last = at;
        speed.tok_s.push_back(tok_s);
        speed.prefill_tok_s.push_back(prefill_tok_s);
        while speed.tok_s.len() > SPEED_HISTORY {
            speed.tok_s.pop_front();
            speed.prefill_tok_s.pop_front();
        }
    }

    /// The history as the arrays the monitor draws sparklines from.
    pub fn history_json(&self) -> serde_json::Value {
        let history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let opt = |f: fn(&Sample) -> Option<f64>| -> Vec<Option<f64>> { history.iter().map(f).collect() };
        let speed = self.speed.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "gpu_util": opt(|s| s.gpu_util),
            "gpu_mem_used": opt(|s| s.gpu_mem_used),
            "gpu_temp": opt(|s| s.gpu_temp),
            "gpu_power": opt(|s| s.gpu_power),
            "gpu_pcie_rx_mb": opt(|s| s.gpu_pcie_rx_mb),
            "cpu": opt(|s| s.cpu),
            "ram_used": opt(|s| s.ram_used),
            "tok_s": speed.tok_s.iter().copied().collect::<Vec<_>>(),
            "prefill_tok_s_mean": speed.prefill_tok_s.iter().copied().collect::<Vec<_>>(),
        })
    }
}
