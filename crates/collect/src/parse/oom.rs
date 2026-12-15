// The kernel's OOM-kill lines (mm/oom_kill.c):
//
//     oom-kill:constraint=CONSTRAINT_MEMCG,…,task_memcg=/system.slice/foo.service,task=main,pid=1791,uid=993
//     Memory cgroup out of memory: Killed process 1791 (main) total-vm:68084kB, anon-rss:65152kB, …
//
// The second line starts with `Out of memory:` for a system-wide OOM.

use crate::parse::unit;

/// The `oom-kill:` summary line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub pid: u32,
    pub constraint: Option<String>,
    /// The killed task's cgroup, e.g. `/system.slice/foo.service`.
    pub task_memcg: Option<String>,
    pub task: Option<String>,
    pub uid: Option<u32>,
}

#[must_use]
pub fn summary(message: &str) -> Option<Summary> {
    let fields = message.strip_prefix("oom-kill:")?;
    let value = |key: &str| {
        fields
            .split(',')
            .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))
            .map(str::to_owned)
    };
    Some(Summary {
        pid: value("pid")?.parse().ok()?,
        constraint: value("constraint"),
        task_memcg: value("task_memcg"),
        task: value("task"),
        uid: value("uid").and_then(|uid| uid.parse().ok()),
    })
}

/// The `Killed process` line: the pid and the anonymous memory in KiB.
#[must_use]
pub fn killed(message: &str) -> Option<(u32, Option<u64>)> {
    let (_, rest) = message.split_once("Killed process ")?;
    let pid = rest.split_once(' ')?.0.parse().ok()?;
    let anon_rss = rest
        .split_once("anon-rss:")
        .and_then(|(_, rest)| rest.split_once("kB"))
        .and_then(|(kib, _)| kib.parse().ok());
    Some((pid, anon_rss))
}

/// The unit a cgroup path belongs to: its last component, if that is a
/// service or scope.
#[must_use]
pub fn unit_of(memcg: &str) -> Option<&str> {
    let last = memcg.rsplit('/').next()?;
    matches!(unit::kind(last), Some("service" | "scope")).then_some(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_summary() {
        let line = "oom-kill:constraint=CONSTRAINT_MEMCG,nodemask=(null),cpuset=/,mems_allowed=0,\
            oom_memcg=/system.slice/foo.service,task_memcg=/system.slice/foo.service,task=main,pid=1791,uid=993";
        assert_eq!(
            summary(line),
            Some(Summary {
                pid: 1791,
                constraint: Some("CONSTRAINT_MEMCG".to_owned()),
                task_memcg: Some("/system.slice/foo.service".to_owned()),
                task: Some("main".to_owned()),
                uid: Some(993),
            })
        );
        assert_eq!(summary("Out of memory: Killed process 1 (x)"), None);
    }

    #[test]
    fn reads_killed_process_after_either_prefix() {
        let rest = "Killed process 1791 (main) total-vm:68084kB, anon-rss:65152kB, file-rss:1024kB";
        assert_eq!(
            killed(&format!("Memory cgroup out of memory: {rest}")),
            Some((1791, Some(65152)))
        );
        assert_eq!(
            killed(&format!("Out of memory: {rest}")),
            Some((1791, Some(65152)))
        );
        assert_eq!(killed("oom-kill:constraint=CONSTRAINT_NONE"), None);
    }

    #[test]
    fn finds_the_unit_of_a_cgroup() {
        assert_eq!(unit_of("/system.slice/foo.service"), Some("foo.service"));
        assert_eq!(
            unit_of("/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-x-1.scope"),
            Some("app-gnome-x-1.scope")
        );
        assert_eq!(unit_of("/user.slice/user-1000.slice"), None);
    }
}
