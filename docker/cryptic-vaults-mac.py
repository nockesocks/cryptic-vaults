#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Cryptic Vaults on macOS.

Runs the Linux Cryptic Vaults in a container inside a QEMU VM (Colima profile `cryptic-vaults`), plugs every external disk
into that VM through QEMU's monitor socket (QMP) while Cryptic Vaults runs, and mounts each stick Cryptic Vaults unlocks
at <mount folder>/<name> over SMB. Standard library only: runs on the Mac's /usr/bin/python3.

Layout (install.sh): ~/.local/share/cryptic-vaults/{cryptic_vaults.py,docker/}; settings, mac.json and ctl/ in
~/.config/cryptic-vaults/tui/ — only that subfolder goes into the container (the phone app's signing key lives
one level up on this Mac).
"""
import hashlib
import json
import os
import plistlib
import pwd
import re
import secrets
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

PROFILE = "cryptic-vaults"
LINKS = ("https://github.com/nockesocks/cryptic-vaults/releases/latest",  # the only pages Cryptic Vaults may open
         "https://nockesocks.github.io/tip/?")
APP_DIR = Path(__file__).resolve().parent.parent
TERM_RESET = "\033[?1000l\033[?1003l\033[?1015l\033[?1006l\033[?1004l\033[?2004l\033[?1049l\033[?25h"


def say(msg):
    print(f"\033[1;35m::\033[0m {msg}", flush=True)


# ── running things as the Mac user (Colima and Docker refuse root) ──
USER = os.environ.get("SUDO_USER") or pwd.getpwuid(os.getuid()).pw_name
PW = pwd.getpwnam(USER)
HOME = Path(PW.pw_dir)
CONFIG = HOME / ".config" / "cryptic-vaults" / "tui"
CTL = CONFIG / "ctl"
CLIP_MAX = 1 << 20  # characters the TUI may put on the clipboard in one request
# The VM's socket, not its docker context: `colima stop` deletes the context, and `colima start` on a VM that's
# still running doesn't make it again. The user's own active context is never touched.
DOCKER = ["docker", "--host", f"unix://{HOME}/.colima/{PROFILE}/docker.sock"]
USER_ENV = {"HOME": str(HOME), "USER": USER,
            "PATH": os.environ.get("CRYPTIC_VAULTS_PATH") or "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"}


def as_user(cmd, check=True, **kw):
    env = {**USER_ENV, **kw.pop("env", {})}
    full = (["sudo", "-u", USER] if os.geteuid() == 0 else []) + ["/usr/bin/env", *[f"{k}={v}" for k, v in env.items()], *cmd]
    return subprocess.run(full, check=check, **kw)


def mount_folder() -> Path:
    try:
        folder = json.loads((CONFIG / "mac.json").read_text())["mount_folder"]
        return HOME / folder[2:] if folder.startswith("~/") else Path(folder)  # HOME is root's under sudo
    except (OSError, ValueError, KeyError):
        return HOME / "cryptic-vaults"


def display_folder() -> str:
    folder = str(mount_folder())
    return "~" + folder[len(str(HOME)):] if folder.startswith(str(HOME)) else folder


# ── QEMU monitor ──
class QMP:
    def __init__(self):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(str(HOME / ".colima" / "_lima" / f"colima-{PROFILE}" / "qmp.sock"))
        self.f = self.s.makefile("rb")
        self._reply()  # greeting
        self.cmd("qmp_capabilities")

    def _reply(self):
        while True:
            line = self.f.readline()
            if not line:
                raise RuntimeError("QEMU closed the monitor connection")
            msg = json.loads(line)
            if "event" not in msg:
                return msg

    def cmd(self, name, **args):
        self.s.sendall(json.dumps({"execute": name, "arguments": args}).encode())
        r = self._reply()
        if "error" in r:
            raise RuntimeError(f"{name}: {r['error']['desc']}")
        return r["return"]

    def close(self):
        self.s.close()


def usb_identity(disk: str) -> dict:
    """Name, size and vendor/product/serial: inside the VM the stick is a plain SCSI disk, so the wrapper passes
    its identity in. `id` (the USB serial, else a hash of name and size) is how drives.json remembers it."""
    info = plistlib.loads(subprocess.run(["/usr/sbin/diskutil", "info", "-plist", disk], capture_output=True).stdout or b"<plist/>")
    name = (info.get("MediaName") or "").strip() or "USB drive"
    vendor, _, product = name.partition(" ")
    tree = subprocess.run(["/usr/sbin/ioreg", "-r", "-c", "IOUSBHostDevice", "-l", "-w0", "-a"],
                          capture_output=True).stdout

    def walk(node, usb=None):  # the USB device (serial, vendor) whose subtree holds this disk
        if isinstance(node, dict):
            if node.get("USB Serial Number") or node.get("kUSBSerialNumberString"):
                usb = (node.get("USB Serial Number") or node.get("kUSBSerialNumberString"),
                       node.get("USB Vendor Name") or node.get("kUSBVendorString"))
            if node.get("BSD Name") == disk:
                return usb
            node = list(node.values())
        if isinstance(node, list):
            for x in node:
                if (found := walk(x, usb)):
                    return found
        return None
    try:
        serial, usb_vendor = walk(plistlib.loads(tree)) if tree else (None, None)
    except (ValueError, TypeError):
        serial, usb_vendor = None, None
    if usb_vendor:  # macOS's media name often leaves the maker out ("USB Flash Drive")
        vendor, product = usb_vendor, name
        name = name if name.startswith(usb_vendor) else f"{usb_vendor} {name}"
    size = int(info.get("TotalSize") or info.get("Size") or 0)
    # no serial → name+size, so two identical no-name sticks count as one drive
    ident = re.sub(r"[^\w.-]", "", str(serial or ""))[:36] or "x" + hashlib.sha1(f"{name}{size}".encode()).hexdigest()[:16]
    # The VM must see the drive's real sector size: macOS refuses raw reads that aren't whole sectors, so a
    # 4096-byte-sector drive shown as 512 fails ext4's 1 KiB superblock read and its partition table is
    # written in units macOS doesn't read.
    block = int(info.get("DeviceBlockSize") or 512)
    return {"id": ident, "name": name, "size": size,
            "qemu": {"vendor": vendor[:8] or "USB", "product": (product or name)[:16], "serial": ident,
                     "logical_block_size": block, "physical_block_size": block,
                     "rotation_rate": 1}}  # solid-state, so details don't say HDD


def external_disks() -> set:
    p = subprocess.run(["/usr/sbin/diskutil", "list", "-plist", "external", "physical"], capture_output=True)
    return set(plistlib.loads(p.stdout).get("WholeDisks", [])) if p.returncode == 0 and p.stdout else set()


def ancestor_apps() -> list[str]:
    """The non-system programs above this one: macOS may hold any of them responsible for raw disk access."""
    apps, pid = [], os.getppid()
    while pid > 1:
        ps = subprocess.run(["/bin/ps", "-o", "ppid=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
        lsof = subprocess.run(["/usr/sbin/lsof", "-a", "-p", str(pid), "-d", "txt", "-Fn"], capture_output=True, text=True).stdout
        path = next((line[1:] for line in lsof.splitlines() if line.startswith("n")), "")
        if path and not path.startswith(("/usr/", "/bin/", "/sbin/", "/System/")):
            apps.append(path.split(".app/")[0] + ".app" if ".app/" in path else path)
        pid = int(ps) if ps.isdigit() else 1
    return list(dict.fromkeys(apps))


def access_denied_message(apps: list[str]) -> str:
    """macOS offers no way to grant this from a script, so say exactly what the user has to do."""
    gone = [a for a in apps if not os.path.exists(a)]
    msg = ("macOS denied access to the drive. In System Settings ▸ Privacy & Security ▸ Full Disk Access, remove any "
           f"old entries and add: {', '.join(a for a in apps if a not in gone) or 'your terminal and any multiplexer in it'}. "
           "Then quit them completely and reopen.")
    if gone:
        msg += f" Still running, but upgraded or deleted on disk, so it must be stopped first: {', '.join(gone)}."
    return msg


def has_disk_access() -> bool:
    """Ask macOS directly: as root, only its privacy policy can refuse a read-only open of the internal disk.
    Nothing is read. Any other failure says nothing about the grant, so it counts as access."""
    try:
        os.close(os.open("/dev/rdisk0", os.O_RDONLY))
    except PermissionError:
        return False
    except OSError:
        pass
    return True


def check_disk_access():
    """Before the VM boots, every run, so an upgraded terminal or multiplexer is caught first."""
    if has_disk_access():
        return
    msg = access_denied_message(ancestor_apps())
    log(f"startup: {msg}")
    print(f"\n{msg}\nDrives won't show up until this is fixed.\n", flush=True)
    if sys.stdin.isatty() and input("Continue anyway? [y/N] ").strip().lower() != "y":
        sys.exit(1)


def log(msg: str):
    """Wrapper errors go to a file: printing would draw over the TUI."""
    with open(CONFIG / "cryptic-vaults-mac.log", "a") as f:
        f.write(f"{time.strftime('%F %T')} {msg}\n")


# ── the bridge: disks into the VM, shares onto the Mac ──
class Bridge(threading.Thread):
    def __init__(self, smb_pw: str):
        super().__init__(daemon=True)
        self.smb_pw = smb_pw
        self.info: dict = {}          # diskN → usb_identity(), for every external drive plugged in
        self.disks: set = set()       # diskN plugged into the VM
        self.mounted: set = set()     # share names mounted on the Mac
        self.stop = threading.Event()
        self.base = mount_folder()
        self.prefs_file = CONFIG / "drives.json"  # {id: {"auto": bool, "name": str}}; new drives auto-load
        try:
            self.prefs = json.loads(self.prefs_file.read_text())
        except (OSError, ValueError):
            self.prefs = {}

    def run(self):
        last_scan = 0.0
        while not self.stop.is_set():
            try:
                if time.monotonic() - last_scan > 2:
                    last_scan = time.monotonic()
                    self.sync_disks()
                self.handle_requests()
                self.sync_shares()
            except PermissionError as e:  # macOS privacy settings, not file permissions
                log(f"bridge: {e!r} — {access_denied_message(ancestor_apps())}")
            except Exception as e:  # keep the TUI alive; the next round retries
                log(f"bridge: {e!r}")
            self.stop.wait(0.25)

    def auto(self, d: str) -> bool:
        return self.prefs.get(self.info[d]["id"], {}).get("auto", True)

    def sync_disks(self):
        now = external_disks()
        changed = False
        for d in sorted(now - set(self.info)):
            self.info[d] = usb_identity(d)
            self.prefs.setdefault(self.info[d]["id"], {"auto": True})["name"] = self.info[d]["name"]
            if self.auto(d):
                self.plug(d)
            changed = True
        for d in sorted(set(self.info) - now):  # pulled out
            if d in self.disks:
                self.unplug(d)
            del self.info[d]
            changed = True
        if changed:
            self.push_state()

    def handle_requests(self):
        """The TUI writes ctl/requests/<n>.json: {"op": "load" | "release" | "auto", "id": …, "value": bool},
        or {"op": "clip", "value": text} to put text on the Mac's clipboard."""
        reqs = sorted((CTL / "requests").glob("*.json"))
        for r in reqs:
            try:
                req = json.loads(r.read_text())
            except ValueError:
                continue  # still being written; next round
            r.unlink()
            d = next((d for d, i in self.info.items() if i["id"] == req.get("id")), None)
            if req.get("op") == "auto":
                self.prefs.setdefault(req["id"], {})["auto"] = bool(req.get("value"))
            elif d and req.get("op") == "load" and d not in self.disks:
                self.plug(d)
            elif d and req.get("op") == "release" and d in self.disks:
                self.unplug(d)
                subprocess.run(["/usr/sbin/diskutil", "mountDisk", d], capture_output=True)
            elif req.get("op") == "url" and str(req.get("id")).startswith(LINKS):
                as_user(["/usr/bin/open", req["id"]], check=False)  # updates and tips, in the user's browser
            elif req.get("op") == "clip" and isinstance(req.get("value"), str) and len(req["value"]) <= CLIP_MAX:
                as_user(["/usr/bin/pbcopy"], input=req["value"].encode(), check=False)
            elif req.get("op") in ("finder", "terminal", "copy") and req.get("id") in self.mounted:
                self.open_share(req["op"], self.base / req["id"])
        if reqs:
            self.push_state()

    def open_share(self, op: str, path: Path):
        """Finder, a new window of the terminal Cryptic Vaults runs in, or the clipboard — as the user, on the Mac."""
        if op == "finder":
            as_user(["/usr/bin/open", str(path)], check=False)
        elif op == "terminal":  # the app that started Cryptic Vaults; Terminal.app if macOS didn't say
            app = os.environ.get("__CFBundleIdentifier") or "com.apple.Terminal"
            as_user(["/usr/bin/open", "-b", app, str(path)], check=False)
        else:
            as_user(["/usr/bin/pbcopy"], input=str(path).encode(), check=False)

    def push_state(self):
        self.prefs_file.write_text(json.dumps(self.prefs, indent=2) + "\n")
        if os.geteuid() == 0:
            os.chown(self.prefs_file, PW.pw_uid, PW.pw_gid)
        state = [{**{k: i[k] for k in ("id", "name", "size")}, "auto": self.auto(d),
                  "where": "cryptic-vaults" if d in self.disks else "mac", "error": i.get("error")} for d, i in sorted(self.info.items())]
        as_user([*DOCKER, "exec", "-i", "cryptic-vaults", "sh", "-c",
                 "mkdir -p /run/cryptic-vaults && cat > /run/cryptic-vaults/drives.new && mv /run/cryptic-vaults/drives.new /run/cryptic-vaults/drives.json"],
                input=json.dumps(state).encode(), check=False, capture_output=True)

    def plug(self, d: str):
        subprocess.run(["/usr/sbin/diskutil", "unmountDisk", d], capture_output=True)  # it's Cryptic Vaults' now
        try:
            os.chown(f"/dev/r{d}", PW.pw_uid, -1)  # QEMU runs as the user; reset on unplug or replug
        except PermissionError as e:  # macOS privacy settings, not file permissions; Load in the drives pane retries
            self.info[d]["error"] = access_denied_message(ancestor_apps())
            log(f"bridge: {e!r} — {self.info[d]['error']}")
            return
        self.info[d].pop("error", None)
        q = QMP()
        try:
            q.cmd("blockdev-add", driver="raw", **{"node-name": f"c_{d}"},
                  file={"driver": "host_device", "filename": f"/dev/r{d}"})
            q.cmd("device_add", driver="scsi-hd", bus="scsi0.0", drive=f"c_{d}", id=f"c_{d}", **self.info[d]["qemu"])
        finally:
            q.close()
        self.disks.add(d)

    def unplug(self, d: str):
        q = QMP()
        try:
            q.cmd("device_del", id=f"c_{d}")
            for _ in range(50):  # device_del finishes asynchronously
                if not any((b.get("qdev") or "").endswith(f"c_{d}") for b in q.cmd("query-block")):
                    break
                time.sleep(0.1)
            q.cmd("blockdev-del", **{"node-name": f"c_{d}"})
        except RuntimeError:
            pass
        finally:
            q.close()
        if os.geteuid() == 0 and os.path.exists(f"/dev/r{d}"):
            os.chown(f"/dev/r{d}", 0, -1)
        self.disks.discard(d)

    def sync_shares(self):
        wanted = {p.name for p in (CTL / "shares").glob("*")}
        for name in sorted(wanted - self.mounted):
            target = self.base / name
            as_user(["mkdir", "-p", str(target)])
            url = f"//cryptic-vaults:{self.smb_pw}@127.0.0.1:4450/{name}"
            if as_user(["/sbin/mount_smbfs", "-N", url, str(target)], check=False, capture_output=True).returncode == 0:
                self.mounted.add(name)
        for name in sorted(self.mounted - wanted):
            self.release(name)

    def release(self, name: str, force=False) -> bool:
        target = self.base / name
        cmd = ["/sbin/umount", "-f", str(target)] if force else ["/sbin/umount", str(target)]
        if os.path.ismount(target) and as_user(cmd, check=False, capture_output=True).returncode != 0:
            return False  # busy on the Mac: Cryptic Vaults tells the user to close the files
        try:
            target.rmdir()
        except OSError:
            pass
        self.mounted.discard(name)
        return True


def close_all_in_vm():
    """Only matters if the TUI died: a mapper left open outlives the container in the VM's kernel."""
    as_user([*DOCKER, "exec", "cryptic-vaults", "sh", "-c",
             'for m in /media/*; do mountpoint -q "$m" && umount "$m"; done; '
             'for d in /dev/mapper/cryptic-vaults_*; do [ -e "$d" ] && cryptsetup close "${d##*/}"; done; true'],
            check=False, capture_output=True)


def compose(*args, **kw):
    env = {"CRYPTIC_VAULTS_CONFIG": str(CONFIG), **kw.pop("env", {})}
    return as_user([*DOCKER, "compose", "-f", str(APP_DIR / "docker" / "compose.yml"), *args], env=env, **kw)


def start_vm(msg: str = "starting the Cryptic Vaults VM"):
    say(msg)
    as_user(["colima", "start", PROFILE, "--vm-type", "qemu", "--cpus", "2", "--memory", "4", "--disk", "10",
             "--activate=false"], stdout=subprocess.DEVNULL)


def build():
    """install.sh: build the image once, so the first `cryptic-vaults` starts quickly."""
    start_vm("building the Cryptic Vaults image in its VM; this doesn't start the app")
    compose("build")
    say("image built; stopping the VM")
    as_user(["colima", "stop", PROFILE], check=False, capture_output=True)


CLI_HELP = """NAME
  cryptic-vaults - unlock, mount and encrypt LUKS2 drives on a Mac
  Author: nocke

USAGE
  cryptic-vaults [--root-share]

ARGS:

  --root-share     the Mac can read and change every file on a mounted
                   drive, including files only root can read
  --help           shows this menu

EXAMPLES:

  no flags

  Manage your drives. Asks for your sudo password, boots the VM, and
  shows unlocked drives in your mount folder.

  cryptic-vaults

  --root-share

  Reach a file that even sudo can't open from the Mac, such as a backup
  made with sudo on Linux. Anything running as you can then read and
  change every file on a mounted drive, so use it only when needed.

  cryptic-vaults --root-share

  The full guide is in the app: press s, then View Help.
  To update, run the install command again:

  curl -fsSL https://raw.githubusercontent.com/nockesocks/\\
cryptic-vaults/main/install.sh | sh"""


def main():
    if sys.argv[1:] == ["--build"]:  # install.sh only
        return build()
    if sys.argv[1:] == ["--help"]:
        return print(CLI_HELP)
    if sys.argv[1:] not in ([], ["--root-share"]):
        sys.exit("cryptic-vaults: unknown option; see cryptic-vaults --help")
    if os.geteuid() != 0:  # sudo first, as on Linux; the raw disks are root-only
        env = [f"{k}={os.environ[k]}" for k in ("TERM", "COLORTERM", "LANG", "__CFBundleIdentifier") if k in os.environ]
        os.execvp("sudo", ["sudo", "/usr/bin/env", *env, f"CRYPTIC_VAULTS_PATH={os.environ.get('PATH', '')}",
                           sys.executable, os.path.abspath(__file__), *sys.argv[1:]])
    if USER == "root":
        sys.exit("run Cryptic Vaults as yourself, not as root")
    for d in (CONFIG, CTL, CTL / "shares", CTL / "requests"):
        as_user(["mkdir", "-p", str(d)])
    for p in [*(CTL / "shares").glob("*"), *(CTL / "requests").glob("*")]:
        p.unlink()
    check_disk_access()
    start_vm()
    smb_pw = secrets.token_urlsafe(24)
    root_share = sys.argv[1:] == ["--root-share"]
    if root_share:
        say("root share on: anything running as you can read and change every file on a mounted drive")
    compose("up", "-d", "--force-recreate",
            env={"CRYPTIC_VAULTS_SMB_PW": smb_pw, "CRYPTIC_VAULTS_SMB_ROOT": "1" if root_share else "0"},
            stdout=subprocess.DEVNULL)
    bridge = Bridge(smb_pw)
    bridge.start()
    signal.signal(signal.SIGINT, signal.SIG_IGN)  # Ctrl+C belongs to the TUI
    try:
        as_user([*DOCKER, "exec", "-it", "-e", f"TERM={os.environ.get('TERM', 'xterm-256color')}",
                 "-e", f"COLORTERM={os.environ.get('COLORTERM', 'truecolor')}", "-e", "CRYPTIC_VAULTS_HOST=macos", "-e", f"CRYPTIC_VAULTS_MAC_FOLDER={display_folder()}",
                 "-e", "SUDO_USER=cryptic-vaults", "cryptic-vaults", "python3", "/app/cryptic_vaults.py"], check=False)
    finally:
        if sys.stdout.isatty():
            print(TERM_RESET, end="", flush=True)
            subprocess.run(["stty", "sane"])
        say("closing up")
        bridge.stop.set()
        bridge.join(timeout=5)
        for name in sorted(bridge.mounted):  # only left over if the TUI died
            bridge.release(name, force=True)
        close_all_in_vm()
        for d in sorted(bridge.disks):  # left attached, so the next run sees it without a replug
            bridge.unplug(d)
        compose("down", check=False, capture_output=True)
        as_user(["colima", "stop", PROFILE], check=False, capture_output=True)
        say("done")


def failed_step(e: subprocess.CalledProcessError) -> str:
    """The command that failed, without as_user's sudo/env prefix (it carries the session's Samba password)."""
    cmd = [str(c) for c in e.cmd]
    if "/usr/bin/env" in cmd:
        cmd = cmd[cmd.index("/usr/bin/env") + 1:]
    cmd = [c for c in cmd if not re.match(r"^[A-Z_]+=", c)]
    if cmd[1:2] == ["--host"]:
        del cmd[1:3]
    return f"cryptic-vaults: {' '.join(cmd[:4])} failed (exit {e.returncode}); details are above"


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as e:
        sys.exit(failed_step(e))
