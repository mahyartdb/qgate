//! Server-only Dependency process Supervisor (DESIGN.md §5, §6).
//!
//! Owns long-running Dependency children (mihomo, Psiphon) inside the Host
//! process so they outlive individual HTTP requests and caller task drops.
//! Crashed children restart with exponential backoff (`1s, 2s, 4s, 8s, 16s`)
//! up to a restart cap (default `5`), after which the child transitions to
//! [`ProcessState::Unready`] and stops restarting.
//!
//! Never constructed or started inside `ServiceProvider::boot()`: the provider
//! wires this exclusively inside a server-only tick gated by
//! `.when(|host| host.is_server())` (DESIGN.md D5).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use laravel::process::{Process, RunningProcess};

use crate::mihomo::LOOPBACK_HOST;

/// Default graceful stop grace period before force-kill on Unix.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// A Windows Job Object holding one supervised child. Dropping it closes the
/// last handle, and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` ends every process
/// in the Job, so a Host that dies without running its shutdown still takes
/// its Dependencies with it. That is the Windows half of the guarantee
/// `process_group(0)` gives on Unix.
#[cfg(windows)]
struct ChildJob(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a Job handle is a kernel object with no thread affinity: any
// thread may close it, and nothing else is ever done with it.
#[cfg(windows)]
unsafe impl Send for ChildJob {}
#[cfg(windows)]
unsafe impl Sync for ChildJob {}

#[cfg(windows)]
impl ChildJob {
    /// Put the running process `pid` in a new Job. Fails when the process
    /// has already exited, is already in a Job that cannot nest, or the
    /// system refuses the Job.
    fn assign(name: &str, pid: u32) -> Result<Self, String> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

        // SAFETY: every handle is checked before use and closed on every
        // path that leaves it behind. Each pointer is to a local value of
        // the type the call asks for.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(format!("CreateJobObjectW failed: {}", std::io::Error::last_os_error()));
            }
            let handle = ChildJob(job);

            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(u32::MAX),
            ) == 0
            {
                return Err(format!(
                    "SetInformationJobObject failed for Dependency `{name}`: {}",
                    std::io::Error::last_os_error()
                ));
            }

            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(format!(
                    "OpenProcess failed for Dependency `{name}` (pid {pid}): {}",
                    std::io::Error::last_os_error()
                ));
            }
            if AssignProcessToJobObject(job, process) == 0 {
                let error = std::io::Error::last_os_error();
                CloseHandle(process);
                return Err(format!(
                    "AssignProcessToJobObject failed for Dependency `{name}` (pid {pid}): {error}"
                ));
            }
            CloseHandle(process);
            Ok(handle)
        }
    }
}

#[cfg(windows)]
impl Drop for ChildJob {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateJobObjectW` and is closed once, here.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// On Unix the process group `Process` starts each child in is the whole
/// guarantee, so there is nothing to hold.
#[cfg(not(windows))]
type ChildJob = ();

/// Exponential backoff policy for restarting crashed Dependency children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartPolicy {
    pub base_delay: Duration,
    pub max_delay: Duration,
    pub max_restarts: u32,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(16),
            max_restarts: 5,
        }
    }
}

impl RestartPolicy {
    /// Compute the backoff delay before restart attempt `attempt` (0-indexed:
    /// `0 -> base`, `1 -> 2*base`, `2 -> 4*base`, `3 -> 8*base`, `4 -> 16*base`,
    /// clamped at `max_delay`).
    pub fn delay_for(&self, attempt: u32) -> Duration {
        let shift = attempt.min(30);
        let scaled = self.base_delay.saturating_mul(1_u32 << shift);
        scaled.min(self.max_delay)
    }
}

/// Validated launch specification for one supervised Dependency child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSpec {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl ChildSpec {
    /// Build and validate a child specification, refusing empty names,
    /// non-loopback bind flags, or wildcard addresses (`0.0.0.0`, `::`).
    pub fn new(name: impl Into<String>, program: impl Into<PathBuf>, args: Vec<String>) -> Result<Self, String> {
        let name = name.into();
        crate::mihomo::validate_proxy_name(&name)?;
        let program = program.into();
        if program.as_os_str().is_empty() {
            return Err(format!("child `{name}` program path must not be empty"));
        }

        for arg in &args {
            let lower = arg.to_ascii_lowercase();
            if lower == "0.0.0.0"
                || lower == "::"
                || lower == "[::]"
                || lower.contains("0.0.0.0:")
                || lower.contains("[::]:")
                || lower.contains("allow-lan")
            {
                return Err(format!(
                    "child `{name}` argument `{arg}` violates loopback-only bind rule ({LOOPBACK_HOST})"
                ));
            }
        }

        Ok(Self { name, program, args })
    }
}

/// Lifecycle state of one supervised Dependency child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Stopped,
    Running,
    /// Exceeded `max_restarts` consecutive crashes; Supervisor stops restarting.
    Unready,
}

impl ProcessState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Running => "running",
            Self::Unready => "unready",
        }
    }
}

/// Point-in-time status of one supervised Dependency child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSnapshot {
    pub name: String,
    pub state: ProcessState,
    pub pid: Option<u32>,
    pub restarts: u32,
    pub last_error: Option<String>,
}

/// Summary returned by each [`Supervisor::tick`] pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SupervisorTickReport {
    pub restarted: Vec<String>,
    pub marked_unready: Vec<String>,
}

struct ManagedChild {
    spec: ChildSpec,
    process: Option<RunningProcess>,
    /// Held, never read: dropping it closes the Job and kills the child.
    job: Option<ChildJob>,
    state: ProcessState,
    restarts: u32,
    next_restart_at: Option<Instant>,
    last_error: Option<String>,
}

impl ManagedChild {
    fn pid(&self) -> Option<u32> {
        self.process.as_ref().and_then(RunningProcess::id)
    }

    fn running(spec: ChildSpec, running: RunningProcess, job: Option<ChildJob>) -> Self {
        Self {
            spec,
            process: Some(running),
            job,
            state: ProcessState::Running,
            restarts: 0,
            next_restart_at: None,
            last_error: None,
        }
    }

    fn snapshot(&self) -> ProcessSnapshot {
        ProcessSnapshot {
            name: self.spec.name.clone(),
            state: self.state,
            pid: self.pid(),
            restarts: self.restarts,
            last_error: self.last_error.clone(),
        }
    }
}

/// Start one supervised child process and drop its output receiver so
/// long-running daemons never accumulate output chunks in memory. On
/// Windows the returned [`ChildJob`] must outlive the process: dropping it
/// kills the child.
fn spawn(spec: &ChildSpec) -> Result<(RunningProcess, Option<ChildJob>), String> {
    let mut proc_args = Vec::with_capacity(spec.args.len() + 1);
    proc_args.push(spec.program.to_string_lossy().into_owned());
    proc_args.extend(spec.args.iter().cloned());

    let mut running = Process::new(proc_args)
        .forever()
        .quietly()
        .start()
        .map_err(|e| format!("failed to start Dependency `{}`: {e}", spec.name))?;
    drop(running.chunks());

    // A Dependency that cannot be put in a Job still runs: it only loses
    // the die-with-the-Host guarantee, which is not worth refusing it for.
    #[cfg(windows)]
    let job = running.id().and_then(|pid| match ChildJob::assign(&spec.name, pid) {
        Ok(job) => Some(job),
        Err(error) => {
            tracing::warn!(dependency = %spec.name, pid, "child will not die with the Host: {error}");
            None
        }
    });
    #[cfg(not(windows))]
    let job = None;

    Ok((running, job))
}

/// Host-owned Dependency process supervisor.
///
/// Dropping the supervisor drops every held `RunningProcess`, which terminates
/// its child automatically.
pub struct Supervisor {
    policy: RestartPolicy,
    children: Mutex<HashMap<String, ManagedChild>>,
}

impl std::fmt::Debug for Supervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.children.lock().map(|m| m.len()).unwrap_or(0);
        f.debug_struct("Supervisor")
            .field("policy", &self.policy)
            .field("managed_count", &count)
            .finish()
    }
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Supervisor {
    /// Create a Supervisor with the default exponential backoff (`1s..16s`, cap `5`).
    pub fn new() -> Self {
        Self::with_policy(RestartPolicy::default())
    }

    /// Create a Supervisor with an explicit [`RestartPolicy`].
    pub fn with_policy(policy: RestartPolicy) -> Self {
        Self {
            policy,
            children: Mutex::new(HashMap::new()),
        }
    }

    pub fn policy(&self) -> RestartPolicy {
        self.policy
    }

    /// Start (or cleanly replace) a supervised Dependency child.
    pub fn start(&self, spec: ChildSpec) -> Result<ProcessSnapshot, String> {
        let (running, job) = spawn(&spec)?;

        let mut guard = self
            .children
            .lock()
            .map_err(|_| "supervisor lock poisoned".to_owned())?;

        let old = guard.remove(&spec.name);
        let snapshot = ProcessSnapshot {
            name: spec.name.clone(),
            state: ProcessState::Running,
            pid: running.id(),
            restarts: 0,
            last_error: None,
        };
        guard.insert(spec.name.clone(), ManagedChild::running(spec, running, job));
        drop(guard);

        if let Some(previous) = old
            && let Some(proc_handle) = previous.process
        {
            drop(proc_handle);
        }

        Ok(snapshot)
    }

    /// Poll all supervised children without ever blocking on `wait()`.
    ///
    /// - Running children stay running.
    /// - Crashed children restart once their exponential backoff deadline passes.
    /// - Once `restarts >= policy.max_restarts`, the child transitions to
    ///   [`ProcessState::Unready`] and is never restarted again automatically.
    pub fn tick(&self) -> SupervisorTickReport {
        let now = Instant::now();
        let mut report = SupervisorTickReport::default();

        let Ok(mut guard) = self.children.lock() else {
            return report;
        };

        for child in guard.values_mut() {
            if child.state == ProcessState::Stopped || child.state == ProcessState::Unready {
                continue;
            }

            let exited = child.process.as_ref().is_none_or(|p| !p.running());
            if exited {
                child.process = None;
                if child.restarts >= self.policy.max_restarts {
                    child.state = ProcessState::Unready;
                    child.next_restart_at = None;
                    child.last_error = Some(format!(
                        "Dependency `{}` exceeded restart cap ({}); marked Unready",
                        child.spec.name, self.policy.max_restarts
                    ));
                    report.marked_unready.push(child.spec.name.clone());
                    continue;
                }

                if let Some(due) = child.next_restart_at {
                    if now >= due {
                        match spawn(&child.spec) {
                            Ok((running, job)) => {
                                child.job = job;
                                child.restarts = child.restarts.saturating_add(1);
                                child.process = Some(running);
                                child.state = ProcessState::Running;
                                child.next_restart_at = None;
                                report.restarted.push(child.spec.name.clone());
                            }
                            Err(err) => {
                                child.restarts = child.restarts.saturating_add(1);
                                child.last_error =
                                    Some(format!("failed to restart Dependency `{}`: {err}", child.spec.name));
                                if child.restarts >= self.policy.max_restarts {
                                    child.state = ProcessState::Unready;
                                    child.next_restart_at = None;
                                    report.marked_unready.push(child.spec.name.clone());
                                } else {
                                    let delay = self.policy.delay_for(child.restarts - 1);
                                    child.next_restart_at = Some(now + delay);
                                }
                            }
                        }
                    }
                } else {
                    let delay = self.policy.delay_for(child.restarts);
                    child.next_restart_at = Some(now + delay);
                    child.last_error = Some(format!(
                        "Dependency `{}` exited unexpectedly; scheduling restart {}",
                        child.spec.name,
                        child.restarts + 1
                    ));
                }
            }
        }

        report
    }

    /// Return a snapshot of one managed child, if registered.
    pub fn status(&self, name: &str) -> Option<ProcessSnapshot> {
        let guard = self.children.lock().ok()?;
        let child = guard.get(name)?;
        if child.state == ProcessState::Running && child.process.as_ref().is_some_and(|p| !p.running()) {
            return Some(ProcessSnapshot {
                name: child.spec.name.clone(),
                state: ProcessState::Stopped,
                pid: None,
                restarts: child.restarts,
                last_error: child.last_error.clone(),
            });
        }
        Some(child.snapshot())
    }

    /// Whether `name` currently has a live child process.
    pub fn is_running(&self, name: &str) -> bool {
        self.status(name)
            .is_some_and(|snap| snap.state == ProcessState::Running)
    }

    /// List snapshots of every managed child.
    pub fn list(&self) -> Vec<ProcessSnapshot> {
        let Ok(guard) = self.children.lock() else {
            return Vec::new();
        };
        guard.values().map(ManagedChild::snapshot).collect()
    }

    /// Stop one managed child cleanly and remove it from supervision.
    pub async fn stop(&self, name: &str) -> Result<bool, String> {
        let removed = {
            let mut guard = self
                .children
                .lock()
                .map_err(|_| "supervisor lock poisoned".to_owned())?;
            guard.remove(name)
        };

        let Some(mut child) = removed else {
            return Ok(false);
        };
        child.state = ProcessState::Stopped;

        if let Some(proc_handle) = child.process.take() {
            let _ = proc_handle.stop(STOP_GRACE).await;
        }
        Ok(true)
    }

    /// Stop every managed child cleanly (used on server shutdown).
    pub async fn stop_all(&self) -> Result<(), String> {
        let drained: Vec<ManagedChild> = {
            let mut guard = self
                .children
                .lock()
                .map_err(|_| "supervisor lock poisoned".to_owned())?;
            guard.drain().map(|(_, child)| child).collect()
        };

        for mut child in drained {
            child.state = ProcessState::Stopped;
            if let Some(proc_handle) = child.process.take() {
                let _ = proc_handle.stop(STOP_GRACE).await;
            }
        }
        Ok(())
    }
}
