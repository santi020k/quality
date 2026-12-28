//! Shares worker capacity between the checks of one run, the tools those checks
//! start, and every other Quality process of the same user on this machine.
//!
//! A run's worker budget is the stricter of `--job-budget` and `QUALITY_JOB_BUDGET`,
//! or the machine's capacity when neither is set. Each check plans an equal share of
//! that budget. Just before a check starts, it leases up to its share from a
//! machine-wide pool of lock files, so concurrent Quality processes split the machine
//! instead of each assuming it is alone.
//!
//! Leasing never waits. A check that finds the machine fully leased still starts, with
//! one worker, so no check is starved or deadlocked by another process, by a nested
//! run, or by checks that wait for each other. The kernel releases a lease when its
//! process exits, so a crashed run cannot leave capacity behind.
//!
//! The leased count reaches child tools through `CARGO_BUILD_JOBS`,
//! `TURBO_CONCURRENCY`, `VITEST_MAX_WORKERS`, and `QUALITY_JOB_BUDGET` for nested Quality
//! runs. A stricter value set by the task or the caller always wins. Limits are set on
//! the child process only, never in the task's declared environment, so they never
//! change cache keys.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// A ceiling on the workers of a run, set by the caller or by a parent Quality run.
pub(crate) const BUDGET_VARIABLE: &str = "QUALITY_JOB_BUDGET";
/// The number of workers this machine offers to every Quality process together.
pub(crate) const MACHINE_VARIABLE: &str = "QUALITY_MACHINE_JOBS";
/// Where the machine-wide lock files live.
pub(crate) const DIRECTORY_VARIABLE: &str = "QUALITY_RESOURCE_DIR";
/// Set for every analyzer process tree, so a nested run knows a parent leased for it.
const NESTED_VARIABLE: &str = "QUALITY_ACTIVE_INVOCATIONS";
/// Keeps file descriptors bounded on machines with very many cores.
const MAX_SLOTS: usize = 256;

/// How a tool reads its worker limit.
#[derive(Clone, Copy, Debug)]
enum Syntax {
    /// A positive count.
    Count,
    /// A positive count, or a negative count of processors to leave free (Cargo).
    CountOrNegative,
    /// A positive count, or a percentage of processors (Turbo, Vitest).
    CountOrPercent,
}

/// Limits passed to every check. The leased worker count is the ceiling for each.
const TOOL_LIMITS: [(&str, Syntax); 4] = [
    ("CARGO_BUILD_JOBS", Syntax::CountOrNegative),
    ("TURBO_CONCURRENCY", Syntax::CountOrPercent),
    ("VITEST_MAX_WORKERS", Syntax::CountOrPercent),
    (BUDGET_VARIABLE, Syntax::Count),
];

/// Reads a limit the way its tool would, as a worker count. A value that names no
/// usable count, such as `0` or `auto`, is replaced by the lease.
fn interpret(value: &str, syntax: Syntax, processors: usize) -> Option<usize> {
    let value = value.trim();
    if let Ok(count) = value.parse::<usize>() {
        return (count > 0).then_some(count);
    }
    match syntax {
        Syntax::Count => None,
        Syntax::CountOrNegative => {
            let spare = value.strip_prefix('-')?.parse::<usize>().ok()?;
            (spare > 0).then(|| processors.saturating_sub(spare).max(1))
        }
        Syntax::CountOrPercent => {
            let percent = value.strip_suffix('%')?.trim_end().parse::<usize>().ok()?;
            (percent > 0).then(|| (processors.saturating_mul(percent) / 100).max(1))
        }
    }
}

/// What the process environment says about resources, read once per run.
#[derive(Clone, Debug, Default)]
pub(crate) struct Environment {
    /// Processors available to this process.
    pub(crate) processors: usize,
    /// `QUALITY_MACHINE_JOBS`.
    pub(crate) machine: Option<usize>,
    /// `QUALITY_JOB_BUDGET`.
    pub(crate) budget: Option<usize>,
    /// A parent Quality run already leased the workers of this process tree.
    pub(crate) nested: bool,
    /// `QUALITY_RESOURCE_DIR`.
    pub(crate) directory: Option<PathBuf>,
    /// Tool limits inherited from the caller.
    pub(crate) inherited: BTreeMap<&'static str, String>,
}

impl Environment {
    pub(crate) fn current() -> Self {
        let positive = |name: &str| {
            std::env::var(name)
                .ok()?
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|count| *count > 0)
        };
        Self {
            processors: std::thread::available_parallelism().map_or(1, usize::from),
            machine: positive(MACHINE_VARIABLE),
            budget: positive(BUDGET_VARIABLE),
            nested: std::env::var_os(NESTED_VARIABLE).is_some_and(|value| !value.is_empty()),
            directory: std::env::var_os(DIRECTORY_VARIABLE)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            inherited: TOOL_LIMITS
                .iter()
                .filter_map(|(name, _)| Some((*name, std::env::var(name).ok()?)))
                .collect(),
        }
    }
}

/// The worker plan of one run.
pub(crate) struct Allocation {
    /// Checks this run may start at once.
    pub(crate) jobs: usize,
    /// Workers each check asks for.
    share: usize,
    processors: usize,
    inherited: BTreeMap<&'static str, String>,
    pool: Option<Pool>,
}

/// Plans a run of `checks` checks. A budget set by the caller also caps `--jobs`; the
/// machine's capacity only divides workers, so an explicit `--jobs` above it still
/// starts that many checks, each with one worker.
pub(crate) fn allocate(
    environment: Environment,
    requested_jobs: usize,
    explicit_budget: Option<usize>,
    checks: usize,
) -> Allocation {
    let processors = environment.processors.max(1);
    let machine = environment.machine.unwrap_or(processors).max(1);
    let requested = [explicit_budget, environment.budget]
        .into_iter()
        .flatten()
        .filter(|count| *count > 0)
        .min();
    let budget = requested.unwrap_or(machine);
    let jobs = requested
        .map_or(requested_jobs, |limit| requested_jobs.min(limit))
        .max(1);
    let share = (budget / jobs.min(checks).max(1)).max(1);
    let pool = if environment.nested {
        None
    } else {
        Pool::open(environment.directory, machine)
    };
    Allocation {
        jobs,
        share,
        processors,
        inherited: environment.inherited,
        pool,
    }
}

impl Allocation {
    /// Leases workers for one check until the lease is dropped.
    pub(crate) fn lease(&self) -> Lease {
        match &self.pool {
            Some(pool) => {
                let slots = pool.lease(self.share);
                Lease {
                    workers: slots.len().max(1),
                    _slots: slots,
                }
            }
            None => Lease {
                workers: self.share,
                _slots: Vec::new(),
            },
        }
    }

    /// The limits to set on a check's process. A stricter limit in the task's own
    /// environment, or inherited from the caller, is kept.
    pub(crate) fn limits(
        &self,
        lease: &Lease,
        task_environment: &BTreeMap<String, String>,
    ) -> Vec<(&'static str, String)> {
        TOOL_LIMITS
            .iter()
            .map(|(name, syntax)| {
                let requested = task_environment
                    .get(*name)
                    .into_iter()
                    .chain(self.inherited.get(name))
                    .filter_map(|value| interpret(value, *syntax, self.processors))
                    .min();
                let limit = requested.map_or(lease.workers, |count| count.min(lease.workers));
                (*name, limit.to_string())
            })
            .collect()
    }
}

/// Workers held by one running check.
pub(crate) struct Lease {
    workers: usize,
    _slots: Vec<Slot>,
}

// A concurrent spawn may briefly hold a duplicate descriptor until exec. Release
// locks explicitly so the next check can reclaim capacity as soon as this one ends.
#[cfg(unix)]
impl Drop for Lease {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        for file in &self._slots {
            // SAFETY: the lease owns the open descriptor throughout this call.
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}

impl Lease {
    #[cfg(test)]
    pub(crate) fn workers(&self) -> usize {
        self.workers
    }
}

#[cfg(any(unix, windows))]
type Slot = std::fs::File;
#[cfg(not(any(unix, windows)))]
type Slot = ();

/// Machine-wide capacity as lock files: a slot is leased while a process holds an
/// exclusive advisory lock on it.
#[cfg(any(unix, windows))]
struct Pool {
    directory: PathBuf,
    slots: usize,
}

#[cfg(any(unix, windows))]
impl Pool {
    /// Without a private directory, the run keeps only its own budget.
    fn open(directory: Option<PathBuf>, slots: usize) -> Option<Self> {
        let directory = directory.unwrap_or_else(|| {
            #[cfg(unix)]
            {
                // SAFETY: getuid has no preconditions and cannot fail.
                let user = unsafe { libc::getuid() };
                std::env::temp_dir().join(format!("quality-resources-{user}"))
            }
            #[cfg(windows)]
            {
                std::env::temp_dir().join("quality-resources")
            }
        });
        match prepare(&directory) {
            Ok(()) => Some(Self {
                directory,
                slots: slots.clamp(1, MAX_SLOTS),
            }),
            Err(error) => {
                crate::progress::note(&format!(
                    "Note: workers are not shared with other Quality runs: {}: {error}",
                    directory.display()
                ));
                None
            }
        }
    }

    /// Takes up to `wanted` free slots without waiting. Each process starts at its
    /// own offset, so concurrent runs rarely contend for the same files.
    fn lease(&self, wanted: usize) -> Vec<Slot> {
        let offset = usize::try_from(std::process::id()).unwrap_or_default() % self.slots;
        let mut held = Vec::new();
        for index in 0..self.slots {
            if held.len() >= wanted {
                break;
            }
            let slot = (offset + index) % self.slots;
            if let Some(file) = try_slot(&self.directory.join(format!("slot-{slot}"))) {
                held.push(file);
            }
        }
        held
    }
}

/// Creates the directory if needed and accepts it only when this user owns it and
/// nobody else can write to it, so another account cannot hold or forge leases.
#[cfg(unix)]
fn prepare(directory: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let metadata = std::fs::symlink_metadata(directory)?;
    // SAFETY: getuid has no preconditions and cannot fail.
    let user = unsafe { libc::getuid() };
    let writable_by_others = metadata.permissions().mode() & 0o022 != 0;
    if !metadata.is_dir() || metadata.uid() != user || writable_by_others {
        return Err(std::io::Error::other(
            "not a directory that only this user can write",
        ));
    }
    Ok(())
}

/// Locks one slot file without waiting. The descriptor is close-on-exec, so analyzers
/// and the processes they detach never inherit the lease.
#[cfg(unix)]
fn try_slot(path: &std::path::Path) -> Option<Slot> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    // SAFETY: the descriptor is open for the whole call, and flock only changes the
    // advisory lock held by this open file description.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    locked.then_some(file)
}

#[cfg(windows)]
fn prepare(directory: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(directory)?;
    if !std::fs::symlink_metadata(directory)?.is_dir() {
        return Err(std::io::Error::other("expected a worker directory"));
    }
    Ok(())
}

// An exclusive handle leases a slot until the process closes it or exits.
#[cfg(windows)]
fn try_slot(path: &std::path::Path) -> Option<Slot> {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
        .ok()
}

/// Without portable advisory locks, every request up to the machine's capacity is
/// granted and only the run's own budget applies.
#[cfg(not(any(unix, windows)))]
struct Pool {
    slots: usize,
}

#[cfg(not(any(unix, windows)))]
impl Pool {
    fn open(_directory: Option<PathBuf>, slots: usize) -> Option<Self> {
        Some(Self {
            slots: slots.clamp(1, MAX_SLOTS),
        })
    }

    fn lease(&self, wanted: usize) -> Vec<Slot> {
        vec![(); wanted.min(self.slots)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(processors: usize) -> Environment {
        Environment {
            processors,
            nested: true,
            ..Environment::default()
        }
    }

    fn limits(allocation: &Allocation, task: &[(&str, &str)]) -> BTreeMap<&'static str, String> {
        let task = task
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        allocation
            .limits(&allocation.lease(), &task)
            .into_iter()
            .collect()
    }

    #[test]
    fn limits_are_read_the_way_each_tool_reads_them() {
        assert_eq!(interpret("3", Syntax::Count, 8), Some(3));
        assert_eq!(interpret(" 3 ", Syntax::Count, 8), Some(3));
        assert_eq!(interpret("0", Syntax::Count, 8), None);
        assert_eq!(interpret("auto", Syntax::CountOrPercent, 8), None);
        assert_eq!(interpret("-2", Syntax::Count, 8), None);
        assert_eq!(interpret("-2", Syntax::CountOrNegative, 8), Some(6));
        assert_eq!(interpret("-20", Syntax::CountOrNegative, 8), Some(1));
        assert_eq!(interpret("-0", Syntax::CountOrNegative, 8), None);
        assert_eq!(interpret("50%", Syntax::CountOrPercent, 8), Some(4));
        assert_eq!(interpret("10%", Syntax::CountOrPercent, 8), Some(1));
        assert_eq!(interpret("0%", Syntax::CountOrPercent, 8), None);
        assert_eq!(interpret("50%", Syntax::CountOrNegative, 8), None);
    }

    #[test]
    fn the_machine_is_the_default_budget_and_does_not_cap_jobs() {
        let allocation = allocate(environment(8), 8, None, 2);
        assert_eq!((allocation.jobs, allocation.share), (8, 4));
        let allocation = allocate(environment(8), 8, None, 20);
        assert_eq!((allocation.jobs, allocation.share), (8, 1));
        // An explicit --jobs above the machine still starts that many checks.
        let allocation = allocate(environment(4), 16, None, 16);
        assert_eq!((allocation.jobs, allocation.share), (16, 1));
        let machine = Environment {
            machine: Some(12),
            ..environment(4)
        };
        assert_eq!(allocate(machine, 2, None, 2).share, 6);
    }

    #[test]
    fn the_stricter_requested_budget_wins_and_caps_jobs() {
        let allocation = allocate(environment(8), 8, Some(6), 10);
        assert_eq!((allocation.jobs, allocation.share), (6, 1));
        let allocation = allocate(environment(8), 2, Some(6), 10);
        assert_eq!((allocation.jobs, allocation.share), (2, 3));
        let inherited = Environment {
            budget: Some(2),
            ..environment(8)
        };
        let allocation = allocate(inherited.clone(), 8, Some(6), 10);
        assert_eq!((allocation.jobs, allocation.share), (2, 1));
        let allocation = allocate(inherited, 8, None, 1);
        assert_eq!((allocation.jobs, allocation.share), (2, 2));
        assert_eq!(allocate(environment(8), 3, Some(1), 3).share, 1);
    }

    #[test]
    fn stricter_task_and_caller_limits_are_kept() {
        let caller = Environment {
            inherited: BTreeMap::from([
                ("TURBO_CONCURRENCY", "1".to_owned()),
                ("CARGO_BUILD_JOBS", "64".to_owned()),
            ]),
            ..environment(8)
        };
        let allocation = allocate(caller, 2, Some(8), 2);
        let applied = limits(
            &allocation,
            &[
                ("VITEST_MAX_WORKERS", "25%"),
                ("CARGO_BUILD_JOBS", "-6"),
                ("QUALITY_JOB_BUDGET", "0"),
            ],
        );
        assert_eq!(applied["CARGO_BUILD_JOBS"], "2");
        assert_eq!(applied["TURBO_CONCURRENCY"], "1");
        assert_eq!(applied["VITEST_MAX_WORKERS"], "2");
        assert_eq!(applied["QUALITY_JOB_BUDGET"], "4");
        let applied = limits(
            &allocation,
            &[("VITEST_MAX_WORKERS", "10%"), ("TURBO_CONCURRENCY", "8")],
        );
        assert_eq!(applied["TURBO_CONCURRENCY"], "1");
        assert_eq!(applied["VITEST_MAX_WORKERS"], "1");
        assert_eq!(applied["CARGO_BUILD_JOBS"], "4");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn concurrent_runs_split_the_machine_without_waiting() {
        let directory = tempfile::tempdir().unwrap();
        let shared = |budget| Environment {
            processors: 64,
            machine: Some(4),
            budget,
            directory: Some(directory.path().join("slots")),
            ..Environment::default()
        };
        let first = allocate(shared(None), 1, None, 1);
        let second = allocate(shared(Some(2)), 1, None, 1);
        let held = first.lease();
        assert_eq!(held.workers(), 4);
        // A fully leased machine still starts the check, with one worker.
        let starved = second.lease();
        assert_eq!(starved.workers(), 1);
        assert_eq!(limits(&second, &[])["CARGO_BUILD_JOBS"], "1");
        drop(held);
        let freed = second.lease();
        assert_eq!(freed.workers(), 2);
        assert_eq!(first.lease().workers(), 2);
        drop((starved, freed));
        assert_eq!(first.lease().workers(), 4);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn nested_runs_use_the_lease_of_their_parent() {
        let directory = tempfile::tempdir().unwrap();
        let shared = |nested: bool| Environment {
            processors: 64,
            machine: Some(2),
            budget: nested.then_some(2),
            nested,
            directory: Some(directory.path().to_path_buf()),
            ..Environment::default()
        };
        let parent = allocate(shared(false), 1, None, 1);
        let _held = parent.lease();
        let child = allocate(shared(true), 4, None, 1);
        assert_eq!(child.jobs, 2);
        assert_eq!(child.lease().workers(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_other_users_can_write_is_not_trusted() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let open = directory.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(prepare(&open).is_err());
        let link = directory.path().join("link");
        let private = directory.path().join("private");
        std::fs::create_dir(&private).unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&private, &link).unwrap();
        assert!(prepare(&link).is_err());
        assert!(prepare(&private).is_ok());
        assert!(prepare(&directory.path().join("new/nested")).is_ok());

        // Without a trusted pool, a run keeps its own budget.
        let untrusted = Environment {
            processors: 8,
            directory: Some(open),
            ..Environment::default()
        };
        let allocation = allocate(untrusted, 2, None, 2);
        assert!(allocation.pool.is_none());
        assert_eq!(allocation.lease().workers(), 4);
    }
}
