# Integration tests

Cryptic Vaults is a disk tool, so its core tasks are tested against real block devices. Nothing here is part of
the shipped app (`publish = false`).

## What `itest` covers

It calls the core tasks with the real `SystemRunner` on loop devices backed by 256 MiB image files:

1. `task_encrypt` (ext4) on a loop treated as a whole disk, `task_mount`, write and read back a file, `task_umount`
   (locks the volume), a wrong passphrase gives `WrongPassphrase`, mount again and the file is there.
2. `task_container` on the mounted volume, `task_umount` of the container, `task_attach`, data still inside.
3. `task_edit`: LUKS label, filesystem label and passphrase change; the old passphrase fails, the new one mounts.
4. `task_format` to exfat and vfat (skipped if the mkfs is missing), mount, `uid=` option and owner checked.
5. `task_wipe` quick on the formatted loop and on the LUKS loop; lsblk then shows no filesystem.

Every step prints `PASS`, `FAIL` or `SKIP`; any FAIL exits 1.

## How to run (on the Mac, by the orchestrator)

```text
tests/integration/run.sh
```

It builds `itest` for Linux in a `rust:1-slim-trixie` container (repo mounted read-only, output in the Docker
volume `cv-itest-target`), then runs it in the throwaway container `cv-itest` from `cryptic-vaults:latest`
(or `cryptic-vaults-itest:latest`, built if that image is missing), `--privileged -v /dev:/dev`. It talks only to
the Colima VM `cryptic-vaults` (`~/.colima/cryptic-vaults/docker.sock`).

## Safety rules

- Never while the owner's `cryptic-vaults` container runs: `run.sh` refuses.
- `itest` refuses unless it is root, on Linux, with `CRYPTIC_VAULTS_ITEST=1`.
- It only names loop devices it created itself (each is asserted before any task touches it) and cleans up in a
  drop guard even on failure: unmount, `cryptsetup close`, `losetup -d`, delete the images.
- Never run `itest` on a real machine; it formats and wipes.

## Manual Mac check

`docker/test_mac.py` drove the Python app and cannot work with the Rust binaries. Until the Mac wrapper has a
scripted check, do it by hand with a throwaway image holding a LUKS2 volume:

1. Attach it as a disk: `hdiutil attach -nomount -imagekey diskimage-class=CRawDiskImage <image>`.
2. Run `cryptic-vaults`, find the disk, press the unlock key and enter the passphrase.
3. In Finder, open the share (`~/cryptic-vaults/<name>`), create a file, check it appears.
4. Quit with `q` and check the volume is unmounted and the share is gone; `hdiutil detach` the disk.
