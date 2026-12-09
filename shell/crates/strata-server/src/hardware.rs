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
}

#[derive(Default)]
pub struct Hardware {
    latest: Mutex<Sample>,
    history: Mutex<VecDeque<Sample>>,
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
                "--query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,name,pcie.link.gen.current,pcie.link.gen.max,pcie.link.width.current,pcie.link.width.max",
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
    if f.len() < 6 {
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
        gpu_pcie_gen: int(6),
        gpu_pcie_gen_max: int(7),
        gpu_pcie_width: int(8),
        gpu_pcie_width_max: int(9),
        cpu: None,
    };
    let vram_mb = num(2).map(|v| v as u64);
    Some((sample, f[5].to_string(), vram_mb.unwrap_or(0)))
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
                None => Sample {
                    at: now(),
                    ..Sample::default()
                },
            };

            system.refresh_cpu_all();
            let cpu = system.global_cpu_usage() as f64;
            sample.cpu = Some(cpu);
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

    /// The history as the arrays the monitor draws sparklines from.
    pub fn history_json(&self) -> serde_json::Value {
        let history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let opt = |f: fn(&Sample) -> Option<f64>| -> Vec<Option<f64>> { history.iter().map(f).collect() };
        serde_json::json!({
            "gpu_util": opt(|s| s.gpu_util),
            "gpu_mem_used": opt(|s| s.gpu_mem_used),
            "gpu_temp": opt(|s| s.gpu_temp),
            "gpu_power": opt(|s| s.gpu_power),
            "cpu": opt(|s| s.cpu),
        })
    }
}
