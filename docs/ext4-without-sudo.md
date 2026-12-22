# Full speed on ext4 without sudo

**Read this first.** The fast ext4 scan reads the disk itself, and file permissions don't apply
there. If you give your user read access to the disk, every program you run can read every file on it:
other users' files, password hashes, private keys. On a machine you share, don't. With LUKS this is
just as true, since the unlocked disk is what you open up.

The alternative is `sudo chonker /`, which exposes nothing to other programs. Mind that anything you
trash then goes to root's trash. Without either, chonker still works, using its slower ordinary walk.

## Try it out

Find the device that holds the filesystem, here for `/`:

```sh
findmnt -no SOURCE,FSTYPE /
```

Let your user read it, putting that device in place of `/dev/DEVICE`:

```sh
sudo setfacl -m "u:$USER:r" /dev/DEVICE
```

This lasts until the next reboot at most. To see whether chonker uses it, run
`chonker PATH --force --timings` and look for phases called `ext4/…`.

To take it back:

```sh
sudo setfacl -x "u:$USER" /dev/DEVICE
```

Don't join the `disk` group instead. That usually lets you write to every disk as well.

## Make it permanent

A udev rule can repeat this at every boot. Get the filesystem's id with `findmnt -no UUID /`, then
create `/etc/udev/rules.d/99-chonker.rules`, filling in the id and your user name:

```
SUBSYSTEM=="block", ENV{ID_FS_UUID}=="FILESYSTEM-UUID", RUN+="/usr/bin/setfacl -m u:USERNAME:r $devnode"
```

On NixOS, put it in your configuration:

```nix
services.udev.extraRules = ''
  SUBSYSTEM=="block", ENV{ID_FS_UUID}=="FILESYSTEM-UUID", RUN+="${pkgs.acl}/bin/setfacl -m u:USERNAME:r $devnode"
'';
```

It applies from the next boot. To undo it, remove the rule and reboot.
