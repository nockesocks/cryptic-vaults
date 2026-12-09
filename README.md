<div align="center">

<img src="assets/icon.svg" width="112" alt="Cryptic Vaults icon">

# Cryptic Vaults for Linux and macOS

*LUKS2 encrypted drives from your terminal*

![Linux](https://img.shields.io/badge/Linux-FCC624?style=flat-square&logo=linux&logoColor=black)
![macOS](https://img.shields.io/badge/macOS-555?style=flat-square&logo=apple&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-dea584?style=flat-square&logo=rust&logoColor=black)
[![License: Apache 2.0 + Commons Clause](https://img.shields.io/badge/License-Apache_2.0_%2B_Commons_Clause-blue?style=flat-square)](LICENSE)

[Features](#features) • [Install](#install) • [Usage](#usage) • [macOS](#on-macos) • [Troubleshooting](#troubleshooting)

</div>

<p align="center"><img src="assets/main.svg" alt="Cryptic Vaults showing three USB drives, one of them unlocked and mounted" width="900"></p>

Cryptic Vaults is a keyboard-driven manager for encrypted drives. Plug in a USB stick, unlock it, use your files, lock it again, without remembering a single `cryptsetup` flag. It can also encrypt a new drive, make encrypted container files, and wipe what you no longer need.

Everything it creates is standard **LUKS2**, the format `cryptsetup` uses on Linux. A drive made here opens on any Linux machine, with or without Cryptic Vaults, and in [Cryptic Vaults for Android](https://github.com/nockesocks/cryptic-vaults-android), so one stick moves between your desktop and your phone.

## Built for privacy

- No telemetry, analytics, ads or account.
- Nothing is sent anywhere. On macOS the only network traffic is between your Mac and its own local VM.
- Passphrases are passed straight to `cryptsetup` and never written to disk.
- Your system drive is protected, and anything that erases a drive makes you type its name first.

## Features

- **Unlock and mount** – LUKS2 and LUKS1 drives and partitions, with a second chance when you mistype the passphrase. Drives without encryption mount with the same key, including ext4, btrfs and XFS drives a Mac can't read.
- **Encrypt a drive** – Fresh GPT, one partition, LUKS2 with AES-XTS-512, Argon2id and SHA-512, then ext4, exFAT, btrfs, XFS, FAT or NTFS, whichever tools are installed.
- **Encrypted containers** – Keep an encrypted "vault" file on a normal drive without touching the rest of it.
- **Format and wipe** – Format a drive without encryption in any of the same filesystems. Wipe with a quick signature wipe, zeros, random data, or TRIM for SSDs.
- **Copy anything** – Click a message to copy it, press `y` to copy what you are looking at, or use **Copy log** to copy a whole task log.
- **Edit** – Rename a drive or change its passphrase from its details.
- **Details** – Disk, USB, partition and LUKS header information, plus SMART health on Linux.
- **macOS support** – The same app on a Mac, with your unlocked drives showing up in Finder. See [On macOS](#on-macos).
- **Themes** – Three purple Catppuccin-style themes, with an optional transparent background.

## Install

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/nockesocks/cryptic-vaults/main/install.sh | sh
```

The installer downloads the release for your machine (one program, no Python or other runtime needed), adds cryptsetup and the filesystem tools with `pacman`, `apt`, `dnf` or `zypper`, and installs the `cryptic-vaults` command. The installer verifies the release signature (key fingerprint 97E5 D85B 6113 92BA 2DBF 42E1 D70C 8C69 C675 14A7) and refuses anything unsigned. It needs gpg (macOS: `brew install gnupg`).

### macOS

Cryptic Vaults runs in a small Linux VM on your Mac (tested on Apple silicon), so first install the tools it uses:

```sh
brew install colima docker docker-compose qemu
```

Then run the same installer. It asks where unlocked drives should appear (default `~/cryptic-vaults`) and builds Cryptic Vaults' image in its VM. When it's done, type `cryptic-vaults` to start.

```sh
curl -fsSL https://raw.githubusercontent.com/nockesocks/cryptic-vaults/main/install.sh | sh
```

The installer also checks that the VM can look up names. If a VPN or DNS filter such as Mullvad blocks the VM's lookups, the installer explains how to fix it.

The installer downloads only what it installs and leaves nothing else behind, wherever you run it from. To install from a clone instead, run `./install.sh` inside it. The clone isn't needed afterwards, so you can delete it.

> [!IMPORTANT]
> Cryptic Vaults reads your drives directly, which macOS only allows with **Full Disk Access** (System Settings ▸ Privacy & Security ▸ Full Disk Access). Grant it to your terminal app **and** to any multiplexer you run inside it (tmux, zellij…), then restart them. Without it, drives never show up.

Files on a drive that only root can read, such as a backup made with `sudo` on Linux, can't be opened from the Mac, even with `sudo`. To reach them, start with `cryptic-vaults --root-share`. Anything running as you can then read and change every file on a mounted drive. New files take the owner of their folder, and existing files keep theirs.

To remove Cryptic Vaults, see [Uninstall](#uninstall).

### Update

In Settings, **Check for updates** opens the latest release in your browser. If its version is newer than yours, run the one-line install command again. Your settings are kept.

## Verify your download

Releases are signed with the key "nocke (release signing)", primary fingerprint 97E5 D85B 6113 92BA 2DBF 42E1 D70C 8C69 C675 14A7. Download the release files, then:

Import the signing key (proves you hold the key with that fingerprint):

```bash
gpg --keyserver hkps://keys.openpgp.org --recv-keys 97E5D85B611392BA2DBF42E1D70C8C69C67514A7
```

Check the signature (proves SHA256SUMS was signed by that key):

```bash
gpg --verify SHA256SUMS.asc SHA256SUMS
```

Check the files (proves each file matches the signed list; on macOS use `shasum -a 256 -c SHA256SUMS --ignore-missing`):

```bash
sha256sum -c SHA256SUMS --ignore-missing
```

Optionally check the build provenance (proves the file was built by this repository's release workflow):

```bash
gh attestation verify <file> --repo nockesocks/cryptic-vaults
```

## Usage

```sh
cryptic-vaults
```

Type your sudo password when asked: Cryptic Vaults needs root to unlock and mount drives. `cryptic-vaults --help` lists the options, and the full guide is in the app: press `s`, then **View Help**.

### Keys

| Key | What it does |
|---|---|
| `↑` `↓` | Pick a drive |
| `space` or `⏎` | Details |
| `m` | Mount (asks for the passphrase if the drive is encrypted) |
| `u` | Unmount, and lock it if it's encrypted |
| `e` | Encrypt (erases the drive) |
| `c` | Make an encrypted container file |
| `f` | Format (erases the drive) |
| `w` | Wipe (erases the drive) |
| `a` | Attach an existing container file |
| `r` | Rescan |
| `d` | Drives on this Mac (macOS only) |
| `s` or `-` | Settings |
| `h` or `?` | Help |
| `l` | Command log: every command Cryptic Vaults has run |
| `.` | Actions menu for the drive under the cursor |
| `y` | Copy |
| `esc` | Back |
| `q` | Quit |

### Details

<p align="center"><img src="assets/details.svg" alt="The details panel of an unlocked drive" width="900"></p>

Press `space` on a drive to see everything about it. **:: edit ::** at the bottom renames the drive or changes its passphrase.

### How to…

<details>
<summary><b>Encrypt a USB stick</b></summary>

1. Plug it in and run `cryptic-vaults`.
2. Pick the drive marked `(usb)` and press `e`.
3. Type a passphrase twice.
4. Type the drive's name (for example `/dev/sdb`) to confirm, then press **Encrypt**.

</details>

<details>
<summary><b>Open an encrypted drive</b></summary>

1. Pick it (it says `● locked`) and press `m`.
2. Type your passphrase and press **Mount**.

</details>

<details>
<summary><b>Encrypt only part of a drive</b></summary>

1. Pick the drive and press `m` to mount it.
2. Press `c`, choose a file name and size (for example `10G`), and type a passphrase twice.
3. You get an encrypted vault file on the drive. Nothing else is touched.

To open it later, press `a` and give the path to the vault file.

</details>

<details>
<summary><b>Unplug safely</b></summary>

Pick the drive and press `u`. When it says `● locked`, unplug it.

</details>

<details>
<summary><b>Copy a message or log</b></summary>

- Click a message in the corner to copy its text. It closes as it copies, and every message is also kept in the command log (`l`).
- Press `y` to copy what you are looking at.
- For your terminal's own selection, hold Shift (Option on a Mac) while you drag.
- Task windows and the command log have a **Copy log** button.

</details>

## On macOS

macOS can't read LUKS or ext4, so Cryptic Vaults brings its own Linux. When you start it, Cryptic Vaults boots a small VM, plugs your USB drives into it, and opens the same app you'd use on Linux. Each drive you unlock is shared back to your Mac and appears in your mount folder, so Finder and every other app can use it.

- **Drives load on their own.** Plug one in before or after starting Cryptic Vaults and it shows up within a few seconds.
- **Files appear in `~/cryptic-vaults/<name>`.** A mounted drive's details have **Open in Finder**, **Terminal here** and **Copy path** buttons.
- **`u` unmounts from the Mac first**, then locks the drive. If the Mac still has files open on it, Cryptic Vaults asks you to close them.
- **`q` closes everything**, hands the drives Cryptic Vaults was holding back to your Mac, and shuts the VM down.

### Choosing which drives Cryptic Vaults takes

<p align="center"><img src="assets/mac-drives.svg" alt="The drives pane on macOS" width="900"></p>

Every drive is loaded into Cryptic Vaults by default, including ones you might only want to copy files from. Two ways to hand one back:

- In a drive's details, press **Release to Mac**, or switch **Auto-load** off so Cryptic Vaults leaves it alone next time.
- Press `d` for every drive plugged in right now, with its Auto-load switch and a **Load** or **Release** button.

Cryptic Vaults remembers your choice for each drive, so a drive you released once stays with your Mac until you switch it back on.

> [!NOTE]
> On a Mac, SMART health isn't available: inside the VM a USB drive is a plain virtual disk.

## Troubleshooting

<details>
<summary><b>Unmounting says "target is busy"</b></summary>

Something still has files open on the drive. Close any terminal, file manager or app using it and press `u` again.

</details>

<details>
<summary><b>macOS: a drive encrypted with version 0.2.0 or older says "can't read superblock"</b></summary>

Some USB adapters, mostly ones for large SSDs and hard drives, use 4096-byte sectors. Before 0.2.1, Cryptic Vaults on a Mac handed these drives to its VM as 512-byte drives. ext4 then couldn't mount, and macOS couldn't read the partition table. Cryptic Vaults now passes each drive's real sector size. A drive set up on a Mac with an older version needs encrypting or formatting again, which erases it.

</details>

<details>
<summary><b>macOS: no drives show up, or the log says "Operation not permitted"</b></summary>

macOS is denying access to the drive. Cryptic Vaults checks this each time it starts and shows an error naming the apps involved, and the same text goes to `~/.config/cryptic-vaults/tui/cryptic-vaults-mac.log`. macOS doesn't let an app grant this itself, so the steps are yours.

Your terminal, or a multiplexer inside it, lacks Full Disk Access. The switch can also be on and still not count, for two reasons:

- **The multiplexer was upgraded.** Apps installed as a plain binary, as Homebrew does, are granted by path, and an upgrade changes the path. The old entry stays in the list, and toggling it does nothing. Signed apps such as Terminal keep their grant across updates.
- **Its server is still running.** Closing the terminal doesn't stop a multiplexer's background server, so it keeps the old binary and old permissions.

To fix it:

1. Quit Cryptic Vaults, then stop the server. This closes everything running inside it. For example:
   ```sh
   tmux kill-server
   herdr server stop
   zellij kill-all-sessions
   ```
2. In **System Settings ▸ Privacy & Security ▸ Full Disk Access**, select the old entry and remove it with **−**.
3. Click **+**, press <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>G</kbd>, and add the current binary. `realpath "$(which tmux)"` prints its path; use your multiplexer's name.
4. Reopen your terminal, start Cryptic Vaults, and unplug and replug the drive.

</details>

<details>
<summary><b>macOS: Cryptic Vaults took a drive I wanted to use on the Mac</b></summary>

Open its details and press **Release to Mac**, and switch **Auto-load** off so it isn't taken next time. Press `d` to bring it back later.

</details>

## Build from source

```sh
cargo build --release
```

This builds `cryptic-vaults` (and `cryptic-vaults-mac` for macOS) in `target/release/`. On Linux it needs cryptsetup, util-linux, and the mkfs tools for the filesystems you want (e2fsprogs, exfatprogs, btrfs-progs, xfsprogs, dosfstools, ntfs-3g) at run time.

## Uninstall

```sh
curl -fsSL https://raw.githubusercontent.com/nockesocks/cryptic-vaults/main/install.sh | sh -s -- --uninstall
```

Your settings are kept.

## Where things are

| | Linux | macOS |
|---|---|---|
| `cryptic-vaults` command | `/usr/local/bin/cryptic-vaults` | `~/.local/bin/cryptic-vaults` |
| The app | `/usr/local/lib/cryptic-vaults/` | `~/.local/share/cryptic-vaults/` |
| Settings | `~/.config/cryptic-vaults/settings.json` | `~/.config/cryptic-vaults/tui/` |

> [!NOTE]
> Cryptic Vaults is free, and it stays free. It's licensed under the [Apache License 2.0 with the Commons Clause](LICENSE): anyone, businesses included, may use it, study it, change it and share it, but nobody may sell it, or sell a product or service built mainly on it. That makes it source-available rather than "open source" in the strict sense, on purpose.

## Trademark

Cryptic and the Cryptic padlock are trademarks of the developer. The license covers the code, not the name or the logo: a fork or a modified version you distribute needs its own name and icon.

## The Cryptic family

Cryptic Vaults is a member of the Cryptic family of utilities. Check out our other apps:

- [Cryptic Vaults for Android](https://github.com/nockesocks/cryptic-vaults-android): the same LUKS2 drives and containers on your phone.
- Cryptic Pass: a password manager. Coming soon.

See all Cryptic apps on [github.com/nockesocks](https://github.com/nockesocks?tab=repositories&q=cryptic).
