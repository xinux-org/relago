{ self, pkgs }:
let
  segv = pkgs.runCommandCC "relago-segv" { } ''
    mkdir -p $out/bin
    cat > segv.c <<'EOF'
    int main(void) {
      volatile int *p = 0;
      *p = 1;
      return 0;
    }
    EOF
    $CC -O0 -o $out/bin/segv segv.c
  '';
in
pkgs.testers.runNixOSTest {
  name = "relago-segfault";

  nodes.machine = {
    imports = [ self.nixosModules.relago ];

    services.relago.enable = true;
    systemd.coredump.enable = true;

    environment.systemPackages = [ segv ];

    virtualisation = {
      cores = 2;
      memorySize = 2048;
    };
  };

  testScript = ''
    machine.start()
    machine.wait_for_unit("relago-daemon.service")

    with subtest("segfault reaches the journal as a coredump"):
        machine.execute("systemd-run --wait -p LimitCORE=infinity ${segv}/bin/segv")
        machine.wait_until_succeeds(
            "journalctl -q -o cat SYSLOG_IDENTIFIER=systemd-coredump COREDUMP_EXE=${segv}/bin/segv | grep -q .",
            timeout=60,
        )

    with subtest("daemon detects the crash"):
        machine.wait_until_succeeds(
            "journalctl -u relago-daemon.service -o cat | grep -q 'Crash queued for gnome agent.'",
            timeout=60,
        )
        machine.succeed("systemctl is-active relago-daemon.service")
  '';
}
