# A virtual machine with one disk image in `dir` for each filesystem.
{ pkgs, dir, cold, warm }:
let
  disk = fs: {
    name = fs;
    file = "${dir}/${fs}.raw";
    # Not cached by the host, or nothing would ever be uncached.
    driveExtraOpts = { format = "raw"; cache = "none"; aio = "io_uring"; };
    deviceExtraOpts.serial = fs;
  };
in
(pkgs.testers.runNixOSTest {
  name = "chonker-compare";
  nodes.machine = { pkgs, ... }: {
    boot.supportedFilesystems = [ "ext4" "xfs" "btrfs" "zfs" ];
    networking.hostId = "c4040000";
    virtualisation = {
      cores = 6;
      memorySize = 8192;
      qemu.drives = map disk [ "ext4" "xfs" "btrfs" "zfs" ];
    };
    environment.systemPackages = with pkgs; [
      e2fsprogs xfsprogs btrfs-progs python3
      diskus dua dust gdu ncdu parallel-disk-usage
    ];
  };
  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.succeed("COLD=${cold} WARM=${warm} bash /tmp/shared/inside.sh > /tmp/shared/results.md 2> /tmp/shared/errors", timeout=None)
  '';
}).driver
