import shlex

SD_MESSAGE_UNIT_OUT_OF_MEMORY = "fe6faa94e7774663a0da52717891d8ef"
SD_MESSAGE_UNIT_OOMD_KILL = "d989611b15e44c9dbf31e3c81256e4ed"
SD_MESSAGE_UNIT_SUCCESS = "7ad2d189f7e94e70a38c781354912448"

FIXTURES = {
    "CRASH-1": {
        "positive": ["segfault-debug", "segfault-stripped", "abort", "rust-panic-abort",
                     "segfault-user", "segfault-user-service"],
        "negative": ["py-zerodivision", "fail-then-recover", "clean-system-unit"],
    },
    "CRASH-2": {
        "positive": ["segfault-restart"],
        "negative": ["segfault-debug", "fail-then-recover"],
    },
    "SVC-1": {
        "positive": ["py-zerodivision", "fail-then-recover", "segfault-restart"],
        "negative": ["clean-system-unit", "segfault-user-service"],
    },
    "SVC-2": {
        "positive": ["segfault-user-service"],
        "negative": ["clean-user-unit", "py-zerodivision"],
    },
    "MEM-1": {
        "positive": ["mem-oomd"],
        "negative": ["mem-kernel-oom", "py-memory"],
    },
    "MEM-2": {
        "positive": ["mem-kernel-oom"],
        "negative": ["mem-oomd", "py-memory", "java-outofmemory"],
    },
}

RAW = "/tmp/raw"
OUT = "/tmp/fixtures"


def journal_has(matches, grep="_BOOT_ID="):
    # -q: without it, no match prints "-- No entries --", which grep finds.
    return f"journalctl --no-pager -q -o verbose {matches} | grep -q -- {shlex.quote(grep)}"

def coredump_from(matches):
    return journal_has(f"SYSLOG_IDENTIFIER=systemd-coredump {matches}")


def state_is(unit, *states, user=False):
    manager = "--user -M crash-user@" if user else ""
    check = " || ".join(f"test \"$s\" = {s}" for s in states)
    return f"s=$(systemctl {manager} show -p ActiveState --value {unit}); {check}"


def record(scenario, start, *done, timeout=180):
    """Run one scenario and save the journal it produced."""
    with subtest(f"record {scenario}"):
        cursor = machine.succeed(
            "journalctl -n 1 -o export | sed -n 's/^__CURSOR=//p'"
        ).strip()
        machine.execute(start)
        for condition in done:
            machine.wait_until_succeeds(condition, timeout=timeout)
        # Let trailing entries (unit result, coredump processing) arrive.
        machine.sleep(3)
        machine.succeed(
            f"journalctl -o export --after-cursor={shlex.quote(cursor)}"
            f" > {RAW}/{scenario}.export"
        )


def system_crash(scenario, unit):
    record(
        scenario,
        f"systemctl start {unit}",
        coredump_from(f"COREDUMP_UNIT={unit}"),
        state_is(unit, "failed"),
    )


def system_failure(scenario, unit):
    record(scenario, f"systemctl start {unit}", state_is(unit, "failed"))


machine.start()
machine.wait_for_unit("multi-user.target")
machine.wait_for_unit("systemd-oomd.service")
uid = machine.succeed("id -u crash-user").strip()
machine.wait_for_unit(f"user@{uid}.service")
machine.succeed(f"mkdir -p {RAW}")

# CRASH-1 and friends: one crash of a system service.
system_crash("segfault-debug", "xinux-case-segfault-debug.service")
system_crash("segfault-stripped", "xinux-c-segfault.service")
system_crash("abort", "xinux-case-abort.service")
system_crash("rust-panic-abort", "xinux-case-rust-panic-abort.service")

# User-owned crashes.
record(
    "segfault-user",
    "runuser -u crash-user -- sh -c 'ulimit -c unlimited; exec xinux-case-segfault-user'",
    coredump_from(f"COREDUMP_UID={uid} COREDUMP_SIGNAL=11"),
)
unit = "xinux-case-segfault-user-service.service"
record(
    "segfault-user-service",
    f"systemctl --user -M crash-user@ start {unit}",
    coredump_from(f"COREDUMP_USER_UNIT={unit}"),
    state_is(unit, "failed", user=True),
)

# Crash loop up to the start limit.
unit = "xinux-case-segfault-restart.service"
record(
    "segfault-restart",
    f"systemctl start {unit}",
    f"test \"$(systemctl show -p Result --value {unit})\" = start-limit-hit",
    f"test \"$(journalctl -o json SYSLOG_IDENTIFIER=systemd-coredump COREDUMP_UNIT={unit} | wc -l)\" -ge 5",
)

# Unit failures without a crash.
unit = "xinux-case-fail-then-recover.service"
record(
    "fail-then-recover",
    f"systemctl start {unit}",
    f"test \"$(systemctl show -p NRestarts --value {unit})\" = 1",
    state_is(unit, "active"),
)
system_failure("py-zerodivision", "xinux-py-zerodivision.service")
system_failure("py-memory", "xinux-py-memory.service")

# Memory. Errored
unit = "xinux-case-mem-kernel-oom.service"
record(
    "mem-kernel-oom",
    f"systemctl start {unit}",
    journal_has(f"MESSAGE_ID={SD_MESSAGE_UNIT_OUT_OF_MEMORY} UNIT={unit}"),
    state_is(unit, "failed"),
)
unit = "xinux-case-mem-oomd.service"
record(
    "mem-oomd",
    f"systemctl start {unit}",
    journal_has(f"MESSAGE_ID={SD_MESSAGE_UNIT_OOMD_KILL}", grep=unit),
    state_is(unit, "failed", "inactive"),
)
# The crash project's Java module names the unit after the package, not
# xinux-java-<package> like the other modules. The program catches its
# OutOfMemoryError and exits 0, so wait for "Deactivated successfully". Not
# via systemctl show: systemd unloads a unit that stopped cleanly, and a
# reloaded unit reports inactive with every timestamp 0.
# FIXME: fix naming problems in feauture
unit = "outofmemory.service"
record(
    "java-outofmemory",
    f"systemctl start {unit}",
    journal_has(f"MESSAGE_ID={SD_MESSAGE_UNIT_SUCCESS} UNIT={unit}"),
)

# Units that start and finish cleanly. The user manager's PATH has no
# coreutils, so give the full path.
TRUE = "/run/current-system/sw/bin/true"
record("clean-system-unit", f"systemd-run --wait --unit=fixture-clean {TRUE}")
record("clean-user-unit", f"systemd-run --user -M crash-user@ --wait --unit=fixture-clean {TRUE}")

# Lay the recordings out per detector; one recording can serve several.
for detector, groups in FIXTURES.items():
    for scenario in groups["positive"] + groups["negative"]:
        target = f"{OUT}/{detector}/{scenario}"
        machine.succeed(f"mkdir -p {target} && cp {RAW}/{scenario}.export {target}/input.export")

machine.copy_from_vm(OUT)
