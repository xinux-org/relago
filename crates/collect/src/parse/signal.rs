// The name of a signal that can make a process dump core, for entries that
// have `COREDUMP_SIGNAL` but no `COREDUMP_SIGNAL_NAME`. Numbers are Linux's.
#[must_use]
pub fn name(number: u32) -> String {
    let name = match number {
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        11 => "SIGSEGV",
        24 => "SIGXCPU",
        25 => "SIGXFSZ",
        31 => "SIGSYS",
        _ => return format!("SIG{number}"),
    };
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_core_dumping_signals() {
        assert_eq!(name(11), "SIGSEGV");
        assert_eq!(name(6), "SIGABRT");
        assert_eq!(name(40), "SIG40");
    }
}
