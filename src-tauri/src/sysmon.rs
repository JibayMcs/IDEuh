//! Ressources de la machine (processeur, mémoire, processus), lues dans `/proc` (sous Windows,
//! par les API du système via sysinfo), et leur part
//! par nœud de graphe : un processus compte pour le nœud dont il occupe le worktree (agent,
//! tests, build…). Un échantillon sert tous les appels d'un même instant (plusieurs onglets).

#[cfg(unix)]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::AppHandle;

use crate::error::{Result, blocking};

/// Deux lectures plus rapprochées que ça renvoient le même échantillon.
const FRESH: Duration = Duration::from_millis(1200);
const TOP: usize = 12;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcUsage {
    pub pid: u32,
    pub name: String,
    /// Pourcentage d'un cœur (400 % = quatre cœurs pleins).
    pub cpu: f32,
    /// Mémoire résidente, en octets.
    pub mem: u64,
    #[serde(skip)]
    cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NodeUsage {
    /// Projet du graphe (tous les projets ouverts sont relevés).
    pub root: String,
    pub graph_id: i64,
    pub graph_title: String,
    pub node_id: String,
    pub node_title: String,
    pub cpu: f32,
    pub mem: u64,
    pub procs: usize,
    /// Processus le plus gourmand du nœud (`dotnet`, `claude`…).
    pub main: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SystemStats {
    /// Processeur, toutes les unités (0-100).
    pub cpu: f32,
    pub cores: Vec<f32>,
    pub mem_total: u64,
    pub mem_used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub load: [f32; 3],
    /// Processus les plus gourmands en processeur.
    pub top: Vec<ProcUsage>,
    /// Part de chaque nœud en cours des graphes des projets ouverts.
    pub nodes: Vec<NodeUsage>,
}

struct Sample {
    at: Instant,
    #[cfg(unix)]
    cpu_times: Vec<(u64, u64)>,
    #[cfg(unix)]
    proc_times: HashMap<u32, u64>,
    stats: SystemStats,
    procs: Vec<ProcUsage>,
}

static LAST: Mutex<Option<Arc<Sample>>> = Mutex::new(None);

#[cfg(unix)]
fn clock_ticks() -> f32 {
    // SAFETY: simple lecture d'une constante du système.
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if t > 0 { t as f32 } else { 100.0 }
}

#[cfg(unix)]
fn page_size() -> u64 {
    // SAFETY: simple lecture d'une constante du système.
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if p > 0 { p as u64 } else { 4096 }
}

#[cfg(unix)]
/// Temps (occupé, total) de chaque ligne `cpu` de `/proc/stat` : l'ensemble, puis chaque cœur.
fn cpu_times(stat: &str) -> Vec<(u64, u64)> {
    stat.lines()
        .filter(|l| l.starts_with("cpu"))
        .map(|l| {
            let v: Vec<u64> = l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
            let total: u64 = v.iter().take(8).sum();
            let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
            (total.saturating_sub(idle), total)
        })
        .collect()
}

#[cfg(unix)]
fn meminfo(text: &str) -> HashMap<String, u64> {
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            let kb: u64 = v.split_whitespace().next()?.parse().ok()?;
            Some((k.to_string(), kb * 1024))
        })
        .collect()
}

#[cfg(unix)]
/// Temps processeur cumulé d'un processus (utime + stime) depuis `/proc/<pid>/stat`.
fn proc_ticks(stat: &str) -> Option<u64> {
    // Le nom entre parenthèses peut contenir des espaces : on repart de la dernière `)`.
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

#[cfg(unix)]
fn take_sample() -> Arc<Sample> {
    let prev = LAST.lock().unwrap().clone();
    let now = Instant::now();
    let cpu_times = cpu_times(&std::fs::read_to_string("/proc/stat").unwrap_or_default());
    let usage = |i: usize| -> f32 {
        let Some(p) = prev.as_ref().and_then(|p| p.cpu_times.get(i).copied()) else {
            return 0.0;
        };
        let (busy, total) = cpu_times.get(i).copied().unwrap_or((0, 0));
        let dt = total.saturating_sub(p.1);
        if dt == 0 {
            0.0
        } else {
            busy.saturating_sub(p.0) as f32 * 100.0 / dt as f32
        }
    };
    let cores = (1..cpu_times.len()).map(usage).collect();
    let mem = meminfo(&std::fs::read_to_string("/proc/meminfo").unwrap_or_default());
    let get = |k: &str| mem.get(k).copied().unwrap_or(0);
    let load: Vec<f32> = std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split_whitespace()
        .take(3)
        .filter_map(|x| x.parse().ok())
        .collect();

    let (ticks, page) = (clock_ticks(), page_size());
    let elapsed = prev
        .as_ref()
        .map(|p| now.duration_since(p.at).as_secs_f32())
        .unwrap_or(0.0);
    let mut proc_times = HashMap::new();
    let mut procs = Vec::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let dir = e.path();
        let Some(t) = std::fs::read_to_string(dir.join("stat"))
            .ok()
            .and_then(|s| proc_ticks(&s))
        else {
            continue;
        };
        proc_times.insert(pid, t);
        let cpu = match prev.as_ref().and_then(|p| p.proc_times.get(&pid)) {
            Some(before) if elapsed > 0.0 => t.saturating_sub(*before) as f32 / ticks / elapsed * 100.0,
            _ => 0.0,
        };
        let rss = std::fs::read_to_string(dir.join("statm"))
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
            .unwrap_or(0)
            * page;
        procs.push(ProcUsage {
            pid,
            name: std::fs::read_to_string(dir.join("comm"))
                .unwrap_or_default()
                .trim()
                .to_string(),
            cpu,
            mem: rss,
            cwd: std::fs::read_link(dir.join("cwd")).ok(),
        });
    }
    let mut top = procs.clone();
    top.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem)));
    top.truncate(TOP);
    let sample = Arc::new(Sample {
        at: now,
        stats: SystemStats {
            cpu: usage(0),
            cores,
            mem_total: get("MemTotal"),
            mem_used: get("MemTotal").saturating_sub(get("MemAvailable")),
            swap_total: get("SwapTotal"),
            swap_used: get("SwapTotal").saturating_sub(get("SwapFree")),
            load: [
                load.first().copied().unwrap_or(0.0),
                load.get(1).copied().unwrap_or(0.0),
                load.get(2).copied().unwrap_or(0.0),
            ],
            top,
            nodes: vec![],
        },
        cpu_times,
        proc_times,
        procs,
    });
    *LAST.lock().unwrap() = Some(sample.clone());
    sample
}

#[cfg(windows)]
fn take_sample() -> Arc<Sample> {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
    static SYSTEM: std::sync::LazyLock<Mutex<System>> = std::sync::LazyLock::new(|| {
        Mutex::new(System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::nothing().with_cpu_usage())
                .with_memory(MemoryRefreshKind::everything()),
        ))
    });
    let now = Instant::now();
    let (cpu, cores, mem_total, mem_used, swap_total, swap_used) = {
        let mut sys = SYSTEM.lock().unwrap_or_else(|e| e.into_inner());
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        (
            sys.global_cpu_usage(),
            sys.cpus().iter().map(|c| c.cpu_usage()).collect(),
            sys.total_memory(),
            sys.used_memory(),
            sys.total_swap(),
            sys.used_swap(),
        )
    };
    let procs: Vec<ProcUsage> = crate::platform::procs::with(|s| {
        s.processes()
            .iter()
            .map(|(pid, p)| ProcUsage {
                pid: pid.as_u32(),
                name: crate::platform::strip_exe(&p.name().to_string_lossy()).to_string(),
                cpu: p.cpu_usage(),
                mem: p.memory(),
                cwd: p.cwd().map(Path::to_path_buf),
            })
            .collect()
    });
    let mut top = procs.clone();
    top.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem)));
    top.truncate(TOP);
    let sample = Arc::new(Sample {
        at: now,
        stats: SystemStats {
            cpu,
            cores,
            mem_total,
            mem_used,
            swap_total,
            swap_used,
            // Pas de charge moyenne sous Windows.
            load: [0.0; 3],
            top,
            nodes: vec![],
        },
        procs,
    });
    *LAST.lock().unwrap() = Some(sample.clone());
    sample
}

fn sample() -> Arc<Sample> {
    if let Some(s) = LAST.lock().unwrap().clone()
        && s.at.elapsed() < FRESH
    {
        return s;
    }
    take_sample()
}

/// Nœud en cours et son dossier de travail.
#[derive(Debug, Clone)]
struct NodeDir {
    dir: PathBuf,
    root: String,
    graph: i64,
    graph_title: String,
    node: String,
    title: String,
}

/// Dossiers de travail des nœuds en cours des graphes d'un projet : worktree de la tâche d'un
/// agent, worktree du run pour une vérification, des tests ou une commande.
fn node_dirs(root: &Path) -> Vec<NodeDir> {
    let Ok(db) = crate::tasks::open_db(root) else {
        return vec![];
    };
    let active: Vec<String> = crate::orchestrator::NodeState::ACTIVE
        .iter()
        .map(|s| format!("'{s}'"))
        .collect();
    let sql = format!(
        "SELECT n.graph_id, n.node_id, t.slug, n.spec, g.title FROM graph_nodes n
         JOIN graphs g ON g.id = n.graph_id LEFT JOIN tasks t ON t.id = n.task_id
         WHERE g.status IN ('running', 'paused') AND n.state IN ({})",
        active.join(", ")
    );
    let Ok(mut stmt) = db.prepare(&sql) else { return vec![] };
    #[allow(clippy::type_complexity)]
    let rows: Vec<(i64, String, Option<String>, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .map(|it| it.flatten().collect())
        .unwrap_or_default();
    // Worktree du run ouvert de chaque dépôt.
    let runs: std::collections::HashMap<String, PathBuf> = crate::integration::run_infos(root)
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.repo, PathBuf::from(r.worktree)))
        .collect();
    rows.into_iter()
        .filter_map(|(graph, node, slug, spec, graph_title)| {
            let spec = serde_json::from_str::<serde_json::Value>(&spec).ok()?;
            let dir = match slug {
                Some(s) if spec["kind"] == "agent" => root.join(crate::tasks::WORKTREES_DIR).join(s),
                _ => runs.get(spec["repo"].as_str().unwrap_or_default())?.clone(),
            };
            let title = spec["title"].as_str().unwrap_or_default().to_string();
            Some(NodeDir {
                dir,
                root: root.to_string_lossy().into_owned(),
                graph,
                graph_title,
                node,
                title,
            })
        })
        .collect()
}

fn node_usage(procs: &[ProcUsage], dirs: &[NodeDir]) -> Vec<NodeUsage> {
    let mut out: Vec<NodeUsage> = Vec::new();
    for p in procs {
        let Some(cwd) = &p.cwd else { continue };
        // Le dossier le plus précis l'emporte (un worktree de tâche plutôt que la racine).
        let Some(d) = dirs
            .iter()
            .filter(|d| cwd.starts_with(&d.dir))
            .max_by_key(|d| d.dir.as_os_str().len())
        else {
            continue;
        };
        let i = match out
            .iter()
            .position(|u| u.root == d.root && u.graph_id == d.graph && u.node_id == d.node)
        {
            Some(i) => i,
            None => {
                out.push(NodeUsage {
                    root: d.root.clone(),
                    graph_id: d.graph,
                    graph_title: d.graph_title.clone(),
                    node_id: d.node.clone(),
                    node_title: d.title.clone(),
                    ..Default::default()
                });
                out.len() - 1
            }
        };
        let u = &mut out[i];
        if u.main.is_empty() || p.cpu > procs.iter().find(|x| x.name == u.main).map_or(0.0, |x| x.cpu) {
            u.main = p.name.clone();
        }
        u.cpu += p.cpu;
        u.mem += p.mem;
        u.procs += 1;
    }
    out
}

/// Ressources de la machine, avec la part des nœuds en cours des graphes de tous les projets
/// ouverts (`root`, le projet de l'appelant, compris même s'il n'a pas d'onglet).
#[tauri::command]
pub async fn system_stats(root: Option<String>, app: AppHandle) -> Result<SystemStats> {
    let mut roots = crate::tabs::roots(&app);
    if let Some(r) = root {
        let r = crate::guard::check(&app, &r)?;
        if !roots.contains(&r) {
            roots.push(r);
        }
    }
    blocking(move || {
        let s = sample();
        let mut stats = s.stats.clone();
        let dirs: Vec<NodeDir> = roots.iter().flat_map(|r| node_dirs(r)).collect();
        if !dirs.is_empty() {
            stats.nodes = node_usage(&s.procs, &dirs);
        }
        Ok(stats)
    })
    .await
}

/// Relevés de la sonde de performance de l'interface (src/lib/perf.ts), lisibles sans outils
/// de développement : `~/.cache/ideuh/perf-<onglet>.json`.
#[tauri::command]
pub fn perf_dump(label: String, json: String) -> Result<()> {
    let dir = dirs::cache_dir()
        .ok_or_else(|| crate::error::Error::msg("cache introuvable"))?
        .join("ideuh");
    std::fs::create_dir_all(&dir)?;
    let name: String = label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    std::fs::write(dir.join(format!("perf-{name}.json")), json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn parses_proc_files() {
        let stat = "cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0 0 0\nintr 1";
        assert_eq!(cpu_times(stat), [(200, 1000), (100, 500), (100, 500)]);
        assert_eq!(proc_ticks("42 (mon (prog)) S 1 2 3 4 5 6 7 8 9 10 17 25 0 0"), Some(42));
        let m = meminfo("MemTotal:       16000 kB\nMemAvailable:    4000 kB\n");
        assert_eq!(m["MemTotal"], 16000 * 1024);
    }

    #[test]
    fn attributes_processes_to_nodes() {
        let p = |pid, cwd: &str, cpu| ProcUsage {
            pid,
            name: format!("p{pid}"),
            cpu,
            mem: 10,
            cwd: Some(PathBuf::from(cwd)),
        };
        let procs = [
            p(1, "/r/.agent-worktrees/a/src", 50.0),
            p(2, "/r/.agent-worktrees/a", 150.0),
            p(3, "/r", 10.0),
        ];
        let dir = |root: &str, path: &str, node: &str| NodeDir {
            dir: PathBuf::from(path),
            root: root.into(),
            graph: 1,
            graph_title: "G".into(),
            node: node.into(),
            title: format!("Tâche {node}"),
        };
        // Deux projets : chaque processus compte pour le sien.
        let procs = [
            procs[0].clone(),
            procs[1].clone(),
            procs[2].clone(),
            p(4, "/q/.agent-worktrees/b", 30.0),
        ];
        let dirs = [
            dir("/r", "/r/.agent-worktrees/a", "t1"),
            dir("/q", "/q/.agent-worktrees/b", "t1"),
        ];
        let u = node_usage(&procs, &dirs);
        assert_eq!(u.len(), 2);
        assert_eq!(
            (u[0].root.as_str(), u[0].cpu, u[0].mem, u[0].procs, u[0].main.as_str()),
            ("/r", 200.0, 20, 2, "p2")
        );
        assert_eq!(
            (u[1].root.as_str(), u[1].node_title.as_str(), u[1].procs),
            ("/q", "Tâche t1", 1)
        );
    }

    #[test]
    fn samples_this_machine() {
        take_sample();
        std::thread::sleep(Duration::from_millis(50));
        let s = take_sample();
        assert!(!s.stats.cores.is_empty() && s.stats.mem_total > 0);
        assert!(s.procs.iter().any(|p| p.pid == std::process::id()));
    }
}
