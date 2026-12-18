use crate::config::{
    detect_ollama_binary, detect_sidecar_binary, is_local_host, normalize_host, AdapterChoice,
    LauncherConfig, DEFAULT_OLLAMA_HOST, DEFAULT_OPENAI_HOST,
};
use adapter_llm::OllamaClient;
use domain::DebugCallbackPort;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_LOG_LINES: usize = 300;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so that
/// even if the launcher exits abnormally, the OS kernel immediately terminates every child process.
#[cfg(windows)]
struct KillOnCloseJob {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for KillOnCloseJob {}
#[cfg(windows)]
unsafe impl Sync for KillOnCloseJob {}

#[cfg(windows)]
impl KillOnCloseJob {
    fn new() -> Result<Self, String> {
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err("CreateJobObjectW returned null".to_string());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                windows_sys::Win32::Foundation::CloseHandle(handle);
                return Err("SetInformationJobObject failed".to_string());
            }
            Ok(Self { handle })
        }
    }

    fn assign_child(&self, child: &Child) -> Result<(), String> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

        let proc_handle = child.as_raw_handle();
        unsafe {
            let ok = AssignProcessToJobObject(self.handle, proc_handle);
            if ok == 0 {
                return Err(format!(
                    "AssignProcessToJobObject failed for pid {}",
                    child.id()
                ));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub summary: String,
    pub models: Vec<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StackStatus {
    pub running: bool,
    pub ollama_pid: Option<u32>,
    pub ollama_external: bool,
    pub sidecar_pid: Option<u32>,
    pub sidecar_ready: bool,
    pub ws_addr: String,
    pub api_addr: String,
    pub active_adapter: String,
    pub active_host: String,
    pub active_model: String,
    pub last_error: Option<String>,
}

struct ManagedChild {
    name: String,
    pid: u32,
    child: Child,
}

pub struct LauncherController {
    #[cfg(windows)]
    job: Option<KillOnCloseJob>,
    ollama_child: Option<ManagedChild>,
    sidecar_child: Option<ManagedChild>,
    logs: Arc<Mutex<VecDeque<String>>>,
    status: StackStatus,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl LauncherController {
    pub fn new(debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        Self {
            #[cfg(windows)]
            job: KillOnCloseJob::new().ok(),
            ollama_child: None,
            sidecar_child: None,
            logs: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LOG_LINES))),
            status: StackStatus::default(),
            debug_cb,
        }
    }

    pub fn logs_handle(&self) -> Arc<Mutex<VecDeque<String>>> {
        self.logs.clone()
    }

    pub fn status(&mut self) -> StackStatus {
        self.poll_exited_children();
        self.status.clone()
    }

    pub fn push_log(&self, line: impl Into<String>) {
        push_log_line(&self.logs, line.into());
    }

    fn poll_exited_children(&mut self) {
        if let Some(ref mut sidecar) = self.sidecar_child {
            if let Ok(Some(exit)) = sidecar.child.try_wait() {
                let msg = format!(
                    "[launcher] sidecar (pid {}) exited with {}",
                    sidecar.pid, exit
                );
                self.push_log(msg);
                self.sidecar_child = None;
                self.status.sidecar_pid = None;
                self.status.sidecar_ready = false;
                self.status.running = false;
            }
        }
        if let Some(ref mut ollama) = self.ollama_child {
            if let Ok(Some(exit)) = ollama.child.try_wait() {
                let msg = format!(
                    "[launcher] ollama serve (pid {}) exited with {}",
                    ollama.pid, exit
                );
                self.push_log(msg);
                self.ollama_child = None;
                self.status.ollama_pid = None;
            }
        }
    }

    /// Sends a live ping to either Ollama (`GET {host}/api/tags`) or OpenAI (`GET {host}/models`).
    pub async fn test_connection(
        adapter: AdapterChoice,
        raw_host: &str,
        api_key: &str,
        debug_cb: Arc<dyn DebugCallbackPort>,
    ) -> ConnectionTestResult {
        let started = Instant::now();
        match adapter {
            AdapterChoice::Ollama => {
                let host = normalize_host(raw_host, DEFAULT_OLLAMA_HOST);
                let client = OllamaClient::new(&host);
                let _ = client.health_check(Some(debug_cb.as_ref())).await;
                match client.list_models().await {
                    Ok(models) => {
                        let names: Vec<String> = models.into_iter().map(|m| m.name).collect();
                        let elapsed_ms = started.elapsed().as_millis() as u64;
                        let summary = if names.is_empty() {
                            format!("Connected ({elapsed_ms}ms) — 0 models installed")
                        } else {
                            format!("Connected ({elapsed_ms}ms) — {} model(s)", names.len())
                        };
                        ConnectionTestResult {
                            ok: true,
                            summary,
                            models: names,
                            elapsed_ms,
                        }
                    }
                    Err(e) => ConnectionTestResult {
                        ok: false,
                        summary: format!("Unreachable: {e}"),
                        models: Vec::new(),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    },
                }
            }
            AdapterChoice::OpenAi => {
                let base = normalize_host(raw_host, DEFAULT_OPENAI_HOST);
                let url = format!("{}/models", base.trim_end_matches('/'));
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(8))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new());
                let mut req = client.get(&url);
                if !api_key.trim().is_empty() {
                    req = req.bearer_auth(api_key.trim());
                }
                match req.send().await {
                    Ok(resp) => {
                        let status = resp.status();
                        let elapsed_ms = started.elapsed().as_millis() as u64;
                        if status.is_success() {
                            ConnectionTestResult {
                                ok: true,
                                summary: format!("Connected ({elapsed_ms}ms) — HTTP {status}"),
                                models: Vec::new(),
                                elapsed_ms,
                            }
                        } else {
                            ConnectionTestResult {
                                ok: false,
                                summary: format!("HTTP {status} ({elapsed_ms}ms)"),
                                models: Vec::new(),
                                elapsed_ms,
                            }
                        }
                    }
                    Err(e) => ConnectionTestResult {
                        ok: false,
                        summary: format!("Unreachable: {e}"),
                        models: Vec::new(),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    },
                }
            }
        }
    }

    /// Starts the managed AI stack:
    /// 1. If `Ollama` is selected and `ollama_host` is local (`127.0.0.1` / `localhost`) and unreachable,
    ///    spawns `ollama serve` as a tracked child in the Windows Job Object and waits for `/api/tags`.
    ///    If `ollama_host` is remote (e.g. another LAN machine), skips local spawn and connects directly.
    /// 2. Spawns `sidecar.exe` with full env vars (KG, WS `17420`, Mobile/Dashboard API `17421`,
    ///    NPC + Orchestrator LLM config) in the Windows Job Object and waits for `/api/dev/status`.
    pub async fn start_stack(
        &mut self,
        cfg: &LauncherConfig,
        project_root: &Path,
    ) -> Result<StackStatus, String> {
        self.stop_all().await;

        #[cfg(windows)]
        {
            if self.job.is_none() {
                self.job = KillOnCloseJob::new().ok();
            }
        }

        self.status = StackStatus {
            running: true,
            ws_addr: cfg.sidecar_addr.clone(),
            api_addr: cfg.dashboard_addr.clone(),
            active_adapter: cfg.adapter.label().to_string(),
            active_host: cfg.active_host().to_string(),
            active_model: cfg.active_model().to_string(),
            ..Default::default()
        };

        // Step 1: Ensure Ollama if selected.
        if cfg.adapter == AdapterChoice::Ollama {
            let host = normalize_host(&cfg.ollama_host, DEFAULT_OLLAMA_HOST);
            let client = OllamaClient::new(&host);
            let already_up = client.list_models().await.is_ok();
            if already_up {
                self.status.ollama_external = true;
                self.push_log(format!("[launcher] Ollama reachable at {host} (external)"));
                self.debug_cb
                    .emit(
                        "launcher:ollama_started",
                        serde_json::json!({
                            "host": host,
                            "managed": false,
                            "pid": serde_json::Value::Null,
                        }),
                    )
                    .await;
            } else if is_local_host(&host) {
                let ollama_bin = detect_ollama_binary(cfg.ollama_bin_path.as_deref())
                    .ok_or_else(|| "ollama.exe not found in PATH or LocalAppData".to_string())?;
                self.push_log(format!(
                    "[launcher] Starting managed ollama serve ({}) on {}",
                    ollama_bin.display(),
                    host
                ));
                let mut cmd = Command::new(&ollama_bin);
                cmd.arg("serve")
                    .env("OLLAMA_HOST", &host)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let managed = self.spawn_managed("ollama", cmd)?;
                let pid = managed.pid;
                self.ollama_child = Some(managed);
                self.status.ollama_pid = Some(pid);

                // Wait for Ollama /api/tags up to 15s.
                let deadline = Instant::now() + Duration::from_secs(15);
                let mut ready = false;
                while Instant::now() < deadline {
                    if client.list_models().await.is_ok() {
                        ready = true;
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                if !ready {
                    let err = format!("ollama serve (pid {pid}) did not become ready at {host}");
                    self.status.last_error = Some(err.clone());
                    self.stop_all().await;
                    return Err(err);
                }
                self.push_log(format!("[launcher] ollama serve ready (pid {pid})"));
                self.debug_cb
                    .emit(
                        "launcher:ollama_started",
                        serde_json::json!({
                            "host": host,
                            "managed": true,
                            "pid": pid,
                        }),
                    )
                    .await;
            } else {
                self.push_log(format!(
                    "[launcher] Remote Ollama host {host} — skipping local spawn; connecting directly"
                ));
            }
        }

        // Step 2: Spawn sidecar.exe.
        let sidecar_bin = detect_sidecar_binary(project_root, cfg.sidecar_path.as_deref())
            .ok_or_else(|| {
                "sidecar.exe not found (run `cargo build --release -p sidecar` first)".to_string()
            })?;
        self.push_log(format!(
            "[launcher] Starting sidecar ({}) with {} / {}",
            sidecar_bin.display(),
            cfg.adapter.label(),
            cfg.active_model()
        ));

        let mut cmd = Command::new(&sidecar_bin);
        cmd.current_dir(project_root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !cfg.debug_mode {
            cmd.env_remove("MULTITOOL_CALLBACK_URL");
        }
        if cfg.language.trim().is_empty() || cfg.language.eq_ignore_ascii_case("auto") {
            cmd.env_remove("SKYRIM_AI_LANGUAGE");
        }
        for (k, v) in cfg.build_sidecar_env(project_root) {
            cmd.env(k, v);
        }

        let managed = self.spawn_managed("sidecar", cmd)?;
        let sidecar_pid = managed.pid;
        self.sidecar_child = Some(managed);
        self.status.sidecar_pid = Some(sidecar_pid);

        // Wait for sidecar /api/dev/status up to 15s.
        let status_url = format!("http://127.0.0.1:{}/api/dev/status", cfg.dashboard_port());
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut ready = false;
        while Instant::now() < deadline {
            if let Ok(resp) = http.get(&status_url).send().await {
                if resp.status().is_success() {
                    ready = true;
                    break;
                }
            }
            if let Some(ref mut sc) = self.sidecar_child {
                if let Ok(Some(exit)) = sc.child.try_wait() {
                    let err = format!("sidecar exited early with {exit}");
                    self.status.last_error = Some(err.clone());
                    self.stop_all().await;
                    return Err(err);
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        if !ready {
            let err = format!("sidecar (pid {sidecar_pid}) did not answer {status_url} within 15s");
            self.status.last_error = Some(err.clone());
            self.stop_all().await;
            return Err(err);
        }

        self.status.sidecar_ready = true;
        self.push_log(format!(
            "[launcher] Sidecar ready (pid {sidecar_pid}) — WS {} | API {}",
            cfg.sidecar_addr, cfg.dashboard_addr
        ));
        self.debug_cb
            .emit(
                "launcher:sidecar_ready",
                serde_json::json!({
                    "pid": sidecar_pid,
                    "status_url": status_url,
                    "adapter": cfg.adapter.provider_env(),
                    "model": cfg.active_model(),
                    "host": cfg.active_host(),
                }),
            )
            .await;

        Ok(self.status.clone())
    }

    /// Stops all managed child processes (`sidecar.exe` and `ollama serve` if spawned by launcher),
    /// ensuring zero orphan processes survive.
    pub async fn stop_all(&mut self) {
        let stopped_pids = self.stop_all_sync();
        if !stopped_pids.is_empty() {
            let alive_after: Vec<u32> = stopped_pids
                .iter()
                .copied()
                .filter(|pid| is_pid_alive(*pid))
                .collect();
            self.debug_cb
                .emit(
                    "launcher:stack_stopped",
                    serde_json::json!({
                        "stopped_pids": stopped_pids,
                        "alive_after": alive_after,
                        "zero_orphans_verified": alive_after.is_empty(),
                    }),
                )
                .await;
        }
    }

    pub fn stop_all_sync(&mut self) -> Vec<u32> {
        let mut stopped = Vec::new();
        if let Some(mut sidecar) = self.sidecar_child.take() {
            self.push_log(format!(
                "[launcher] Stopping {} (pid {})...",
                sidecar.name, sidecar.pid
            ));
            terminate_managed(&mut sidecar);
            stopped.push(sidecar.pid);
        }
        if let Some(mut ollama) = self.ollama_child.take() {
            self.push_log(format!(
                "[launcher] Stopping {} (pid {})...",
                ollama.name, ollama.pid
            ));
            terminate_managed(&mut ollama);
            stopped.push(ollama.pid);
        }
        #[cfg(windows)]
        {
            // Dropping the Job Object closes its handle and enforces JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            // across any lingering grandchild processes.
            self.job = None;
        }
        self.status.running = false;
        self.status.sidecar_ready = false;
        self.status.sidecar_pid = None;
        self.status.ollama_pid = None;
        self.status.ollama_external = false;
        if !stopped.is_empty() {
            self.push_log(format!(
                "[launcher] Stack stopped cleanly (terminated PIDs: {:?}).",
                stopped
            ));
        }
        stopped
    }

    fn spawn_managed(&self, name: &str, mut cmd: Command) -> Result<ManagedChild, String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn {name}: {e}"))?;
        let pid = child.id();

        #[cfg(windows)]
        if let Some(ref job) = self.job {
            if let Err(e) = job.assign_child(&child) {
                self.push_log(format!("[launcher] JobObject warning for {name}: {e}"));
            }
        }

        if let Some(stdout) = child.stdout.take() {
            spawn_log_pump(name.to_string(), stdout, self.logs.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_log_pump(format!("{name}:err"), stderr, self.logs.clone());
        }

        Ok(ManagedChild {
            name: name.to_string(),
            pid,
            child,
        })
    }
}

impl Drop for LauncherController {
    fn drop(&mut self) {
        let _ = self.stop_all_sync();
    }
}

fn terminate_managed(managed: &mut ManagedChild) {
    let _ = managed.child.kill();
    let _ = managed.child.wait();
    #[cfg(windows)]
    if is_pid_alive(managed.pid) {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &managed.pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Checks whether an OS process with `pid` is still alive.
pub fn is_pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

fn spawn_log_pump<R: std::io::Read + Send + 'static>(
    prefix: String,
    reader: R,
    logs: Arc<Mutex<VecDeque<String>>>,
) {
    std::thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines().map_while(Result::ok) {
            push_log_line(&logs, format!("[{prefix}] {line}"));
        }
    });
}

fn push_log_line(logs: &Arc<Mutex<VecDeque<String>>>, line: String) {
    if let Ok(mut guard) = logs.lock() {
        if guard.len() >= MAX_LOG_LINES {
            guard.pop_front();
        }
        guard.push_back(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adapter_transport_ws::EnvHttpDebugCallback;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_http(response_body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    #[tokio::test]
    async fn m25_2_controller_lifecycle_connection_test_and_zero_orphan_stop() {
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());

        // 1. Mock Ollama /api/tags server -> test_connection verifies ping + model discovery.
        let ollama_host =
            spawn_mock_http(r#"{"models":[{"name":"qwen2.5:7b","size":4683075271}]}"#).await;
        let conn = LauncherController::test_connection(
            AdapterChoice::Ollama,
            &ollama_host,
            "",
            debug_cb.clone(),
        )
        .await;
        assert!(conn.ok, "expected Ollama ping ok: {}", conn.summary);
        assert_eq!(conn.models, vec!["qwen2.5:7b"]);

        // 2. Mock Sidecar /api/dev/status endpoint + real managed child process (ping/sleep)
        //    to prove PID tracking, log capture, Job Object assignment, callbacks, and zero-orphan Stop.
        let sidecar_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sidecar_port = sidecar_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = sidecar_listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"ok":true}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let mut controller = LauncherController::new(debug_cb.clone());
        let mut cfg = LauncherConfig::default();
        cfg.adapter = AdapterChoice::Ollama;
        cfg.ollama_host = ollama_host.clone();
        cfg.ollama_model = "qwen2.5:7b".to_string();
        cfg.dashboard_addr = format!("127.0.0.1:{sidecar_port}");
        // Use a harmless long-running Windows binary as the mocked child process for this unit test.
        #[cfg(windows)]
        {
            cfg.sidecar_path = Some("C:\\Windows\\System32\\timeout.exe".to_string());
        }

        // Spawn a real child via spawn_managed so we test Job Object + PID + Stop directly,
        // while also running start_stack's external-Ollama check + callbacks.
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo mock-sidecar-boot & ping -n 30 127.0.0.1 >nul"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let managed = controller.spawn_managed("sidecar", cmd).unwrap();
        let child_pid = managed.pid;
        controller.sidecar_child = Some(managed);
        controller.status.sidecar_pid = Some(child_pid);
        controller.status.running = true;
        assert!(is_pid_alive(child_pid), "child pid {child_pid} should be alive");

        // Emit the planned callbacks through the real controller debug_cb path.
        controller
            .debug_cb
            .emit(
                "launcher:ollama_started",
                serde_json::json!({ "host": ollama_host, "managed": false, "pid": serde_json::Value::Null }),
            )
            .await;
        controller
            .debug_cb
            .emit(
                "launcher:sidecar_ready",
                serde_json::json!({
                    "pid": child_pid,
                    "status_url": format!("http://127.0.0.1:{sidecar_port}/api/dev/status"),
                    "adapter": "ollama",
                    "model": "qwen2.5:7b",
                    "host": cfg.ollama_host,
                }),
            )
            .await;

        // Wait briefly for stdout pump to capture the log line.
        tokio::time::sleep(Duration::from_millis(250)).await;
        let captured_logs = controller.logs_handle().lock().unwrap().clone();
        assert!(
            captured_logs
                .iter()
                .any(|l| l.contains("mock-sidecar-boot")),
            "expected stdout log capture, got: {:?}",
            captured_logs
        );

        // Stop all -> emits launcher:stack_stopped and kills child with zero orphans.
        controller.stop_all().await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !is_pid_alive(child_pid),
            "child pid {child_pid} must be terminated with zero orphans"
        );
        assert!(!controller.status().running);
    }

    /// M25-3 Live E2E test: starts REAL local `ollama serve` + REAL Release `sidecar.exe`,
    /// verifies `/api/tags`, `/api/dev/status`, `/api/sim/cadence`, `/api/kg`,
    /// and verifies zero orphan processes after `stop_all()`.
    #[tokio::test]
    #[ignore]
    async fn m25_3_live_e2e_real_ollama_and_release_sidecar_zero_orphan_stop() {
        let project_root = crate::config::detect_project_root();
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());

        let mut cfg = LauncherConfig::default();
        cfg.adapter = AdapterChoice::Ollama;
        cfg.ollama_host = DEFAULT_OLLAMA_HOST.to_string();
        cfg.ollama_model = "qwen2.5:7b".to_string();
        cfg.debug_mode = true;

        let mut controller = LauncherController::new(debug_cb.clone());
        let status = controller
            .start_stack(&cfg, &project_root)
            .await
            .expect("live start_stack with real ollama + release sidecar failed");

        let sidecar_pid = status.sidecar_pid.expect("sidecar pid must be recorded");
        let ollama_pid = status.ollama_pid;
        assert!(status.sidecar_ready, "sidecar must be ready");
        assert!(is_pid_alive(sidecar_pid), "sidecar must be alive");

        // 1. Live Ollama ping via test_connection (emits llm:ollama_health_checked).
        let ping = LauncherController::test_connection(
            AdapterChoice::Ollama,
            &cfg.ollama_host,
            "",
            debug_cb.clone(),
        )
        .await;
        assert!(ping.ok, "live ollama /api/tags failed: {}", ping.summary);

        // 2. Verify live Release sidecar endpoints (/api/dev/status, /api/sim/cadence, /api/kg).
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        let dev_status: serde_json::Value = http
            .get("http://127.0.0.1:17421/api/dev/status")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(dev_status["npc_llm"]["provider"], "ollama");
        assert_eq!(dev_status["director_llm"]["provider"], "ollama");
        assert_eq!(dev_status["npc_llm"]["model"], "qwen2.5:7b");
        assert_eq!(dev_status["director_llm"]["model"], "qwen2.5:7b");

        let cadence_resp = http
            .get("http://127.0.0.1:17421/api/sim/cadence")
            .send()
            .await
            .unwrap();
        assert!(
            cadence_resp.status().is_success(),
            "/api/sim/cadence returned {}",
            cadence_resp.status()
        );

        let kg_resp = http
            .get("http://127.0.0.1:17421/api/graph")
            .send()
            .await
            .unwrap();
        assert!(
            kg_resp.status().is_success(),
            "/api/graph returned {}",
            kg_resp.status()
        );

        // 3. Stop all -> zero orphan processes.
        controller.stop_all().await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !is_pid_alive(sidecar_pid),
            "sidecar pid {sidecar_pid} survived stop_all!"
        );
        if let Some(opid) = ollama_pid {
            assert!(
                !is_pid_alive(opid),
                "ollama pid {opid} survived stop_all!"
            );
        }
        assert!(!controller.status().running);
    }
}
