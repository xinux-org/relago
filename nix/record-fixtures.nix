# Not a flake check: recordings differ on every run. Run fixtures only manual
{
  pkgs,
  lib,
  crash,
}:
let
  # Crash-project modules to import, as <module name> = <service name>.
  modules = {
    case-segfault-debug = "xinux-case-segfault-debug";
    case-abort = "xinux-case-abort";
    case-rust-panic-abort = "xinux-case-rust-panic-abort";
    case-segfault-restart = "xinux-case-segfault-restart";
    case-fail-then-recover = "xinux-case-fail-then-recover";
    case-mem-kernel-oom = "xinux-case-mem-kernel-oom";
    case-mem-oomd = "xinux-case-mem-oomd";
    case-segfault-user-service = "xinux-case-segfault-user-service";
    case-segfault-user = "xinux-case-segfault-user";
    c-segfault = "xinux-c-segfault";
    py-zerodivision = "xinux-py-zerodivision";
    py-memory = "xinux-py-memory";
    java-outofmemory = "xinux-java-outofmemory";
  };
in
pkgs.testers.runNixOSTest {
  name = "relago-record-fixtures";

  nodes.machine = {
    imports = map (name: crash.nixosModules.${name}) (lib.attrNames modules);

    services = lib.mapAttrs' (
      _: service:
      lib.nameValuePair service {
        enable = true;
        autoStart = false;
      }
    ) modules;

    systemd.coredump.enable = true;
    boot.kernel.sysctl."vm.panic_on_oom" = 0;
    virtualisation = {
      cores = 2;
      memorySize = 1024;
    };
  };

  testScript = builtins.readFile ./record-fixtures.py;
}
