//! The help guide, in the new keys.

use ratatui::text::Line;

use crate::keys;
use crate::markdown;
use crate::theme::Theme;

const GUIDE: &str = "\
# Install

**Linux** (`pacman`, `apt`, `dnf` or `zypper`). The installer adds what the app needs, and asks for your sudo password:

```sh
curl -fsSL https://raw.githubusercontent.com/nockesocks/cryptic-vaults/main/install.sh | sh
```

Or from a clone:

```sh
git clone https://github.com/nockesocks/cryptic-vaults.git
cd cryptic-vaults && ./install.sh
```

**macOS.** The app runs in a small Linux VM, so install its tools first, then use either command above. The installer asks where unlocked drives should appear (default `~/cryptic-vaults`) and builds the image.

```sh
brew install colima docker docker-compose qemu
```

Then give **Full Disk Access** to your terminal and to any multiplexer inside it (see Troubleshooting).

# Update

In Settings, **Check for updates** opens the latest release in your browser. If its version is newer than yours, run the `curl` command above in a terminal. It always installs the latest version, and your settings are kept. Cryptic Vaults never goes online itself: the installer is a separate program, and it only runs when you run it. From a clone, run `git pull` first, because `./install.sh` installs the files in that clone.

# Uninstall

From a clone, run `./install.sh --uninstall`. Your settings are kept.

# Start

```sh
cryptic-vaults
```

Type your sudo password when asked: the app needs root to unlock and mount drives.

| Option | Where | What it does |
|---|---|---|
| `--help` | both | Shows the options and exits |
| `--no-sudo` | Linux | Starts without root, to browse read-only |
| `--root-share` | macOS | The Mac can read and change every file on a mounted drive, root-only ones too |

# Keys

{{KEYS}}
The bar at the bottom shows the keys of the view you are in; click an entry to press it. `.` opens the actions menu: everything you can do with the drive under the cursor, each with its key. Right-click a drive to open the same menu there.

# How to

**Encrypt a USB stick.** Pick the drive marked `(usb)` and press `e`. Type a passphrase twice, type the drive's name to confirm (for example `/dev/sdb`), then press **Encrypt**. This erases the drive.

**Copy text.** Click a message in the corner to copy it (it closes). Press `y` in the command log, this help or the details to copy that view's text. **Copy log** in the command log copies the whole log; messages are kept there too. Passphrases are never copied. To select text with the mouse as the terminal does, hold `Shift` while dragging (`Option` on macOS), then use the terminal's own copy.

**Open an encrypted drive.** Pick it (it says `● locked`), press `m`, type your passphrase and press **Mount**.

**Encrypt only part of a drive.** Mount the drive with `m`, then press `c`. Choose a file name and size (for example `10G`) and type a passphrase twice. To open the file later, press `a` and give its path.

**Unplug safely.** Pick the drive and press `u`. When it says `● locked`, unplug it.

**Rename a drive or change its passphrase.** Press `space`, then **:: edit ::** at the bottom of the details, or pick Edit in the actions menu.

# On macOS

- **Drives load on their own.** Plug one in before or after starting, and it shows up within a few seconds.
- **Files appear in your mount folder**, by default `~/cryptic-vaults/<name>`. A mounted drive's details have **Open in Finder**, **Terminal here** and **Copy path**.
- **Keep a drive on the Mac.** In its details press **Release to Mac**, and switch **Auto-load** off. Press `d` to see every drive and bring one back.
- **`u` unmounts from the Mac first**, then locks the drive. If the Mac still has files open on it, close them when asked.
- **`q` closes everything**, hands drives back to the Mac and shuts the VM down.
- **Files only root can read**, such as a backup made with `sudo` on Linux, can't be opened from the Mac, even with `sudo`. Start with `cryptic-vaults --root-share` to reach them. Anything running as you can then read and change every file on a mounted drive.
- **SMART health isn't available**: inside the VM a USB drive is a plain virtual disk.

# Troubleshooting

**Unmounting says \"target is busy\".** Something still has files open on the drive. Close it and press `u` again.

**macOS: no drives show up, or \"macOS denied access\".** The app checks this each time it starts, and names the apps involved. Errors also go to `~/.config/cryptic-vaults/tui/cryptic-vaults-mac.log`. macOS doesn't let an app grant this itself, so:

- Quit the app and stop any multiplexer's background server, because closing the terminal doesn't stop it. This closes everything running inside it: `tmux kill-server`, `herdr server stop` or `zellij kill-all-sessions`.
- In **System Settings > Privacy & Security > Full Disk Access**, select any old entry and remove it with **-**. After a Homebrew upgrade the old entry points at a path that no longer exists, and toggling it does nothing.
- Click **+**, press `Cmd+Shift+G`, and add the current binary. `realpath \"$(which tmux)\"` prints its path; use your multiplexer's name.
- Reopen your terminal, start the app, and unplug and replug the drive.

# Where things are

- **Settings:** `~/.config/cryptic-vaults/settings.json` on Linux, `~/.config/cryptic-vaults/tui/` on macOS
- **Project:** https://github.com/nockesocks/cryptic-vaults
";

/// The guide as markdown, with the keys table filled in from the key tables.
pub fn text() -> String {
    GUIDE.replace("{{KEYS}}", &keys::help_table())
}

pub fn lines(width: usize, theme: &Theme) -> Vec<Line<'static>> {
    markdown::render(&text(), width, theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod text {
        use super::*;

        #[test]
        fn keys_table_lists_the_new_keys() {
            let t = text();
            assert!(t.contains("| `.` |"));
            assert!(t.contains("`h` `?`"));
            assert!(t.contains("`s` `-`"));
            assert!(!t.contains("ctrl+p"));
            assert!(!t.contains("{{KEYS}}"));
        }
    }
}
