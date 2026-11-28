#!/usr/bin/env python3
"""Headless check of the macOS drives pane and details controls, inside the image (no VM disks needed):

    docker --host "unix://$HOME/.colima/cryptic-vaults/docker.sock" run --rm -v "$PWD:/src:ro" -e CRYPTIC_VAULTS_HOST=macos --entrypoint python3 \
        cryptic-vaults:latest /src/docker/test_tui.py
"""
import asyncio
import json
import sys
from pathlib import Path

sys.path.insert(0, "/app")
import cryptic_vaults as c  # noqa: E402

state = Path("/run/cryptic-vaults/drives.json")
state.parent.mkdir(parents=True, exist_ok=True)
state.write_text(json.dumps([
    {"id": "AA11", "name": "SanDisk Ultra", "size": 64 << 30, "auto": True, "where": "cryptic-vaults"},
    {"id": "BB22", "name": "Kingston Copy", "size": 32 << 30, "auto": False, "where": "mac", "error": "macOS denied access to the drive."},
]))
c.CTL = Path("/tmp/ctl")
c.load_devices = lambda: ([], "")  # no disks in this container; release looks a drive up by serial


def requests():
    return [json.loads(p.read_text()) for p in sorted((c.CTL / "requests").glob("*.json"))]


async def main():
    app = c.CrypticVaults(False)
    async with app.run_test(size=(140, 40)) as pilot:
        await pilot.pause(2.5)                 # the denial reaches the user without opening the pane
        assert [n.message for n in app._notifications] == ["macOS denied access to the drive."]
        await pilot.press("d")
        await pilot.pause(0.5)
        screen = app.screen
        assert isinstance(screen, c.DrivesScreen), screen
        assert len(screen.query(".drive-row")) == 2
        await pilot.click("#act-1")            # Load the Mac's drive
        await pilot.click("#auto-0")           # turn auto-load off for the Cryptic Vaults one
        await pilot.click("#act-0")            # release it
        await pilot.pause(0.3)
        got = [(r["op"], r["id"], r["value"]) for r in requests()]
        assert got == [("load", "BB22", None), ("auto", "AA11", False), ("release", "AA11", None)], got
        state.write_text(json.dumps([]))       # wrapper says: nothing plugged in
        await pilot.pause(1.5)
        assert len(screen.query(".drive-row")) == 0
        await pilot.press("escape")
        await pilot.press("s")
        await pilot.pause(0.3)
        await pilot.click("#s-help")
        await pilot.pause(0.5)
        assert isinstance(app.screen, c.HelpScreen), app.screen
        await pilot.press("end")               # the guide scrolls from the keyboard
        await pilot.pause(0.3)
        assert app.screen.query_one("#help-text").scroll_y > 0
        await pilot.press("escape")
        await pilot.pause(0.2)
        assert isinstance(app.screen, c.SettingsScreen), app.screen
    print("PASS: drives pane lists, loads, toggles auto-load, releases, and follows the wrapper's list")


async def toast_is_plain_text():
    """A key hint or drive name in a toast must show as typed; [m] used to crash the app."""
    app = c.CrypticVaults(False)
    async with app.run_test(size=(140, 40), notifications=True) as pilot:
        await pilot.pause(0.5)
        app.clear_notifications()
        app.notify("mount it with [m] or [SWAP] [/] [bad")
        await pilot.pause(0.5)
        assert [str(t.render()) for t in app.screen.query("Toast")] == ["mount it with [m] or [SWAP] [/] [bad"]
    print("PASS: toasts show markup-like text as typed")


async def copy_text():
    """Clicking a toast copies it (and on the Mac asks the wrapper's pbcopy); Copy log copies the command log."""
    app = c.CrypticVaults(False)
    async with app.run_test(size=(140, 40), notifications=True) as pilot:
        await pilot.pause(0.5)
        app.clear_notifications()
        msg = "remove [kitty] from Full Disk Access"
        app.notify(msg, severity="error", timeout=60)
        await pilot.pause(0.5)
        await pilot.click("Toast")
        await pilot.pause(0.3)
        assert app._clipboard == msg, app._clipboard
        assert [r["value"] for r in requests() if r["op"] == "clip"][-1:] == [msg]
        await pilot.press("l")
        await pilot.pause(0.3)
        await pilot.click("#copy-log")
        await pilot.pause(0.3)
        assert msg in app._clipboard.splitlines(), app._clipboard
    print("PASS: a clicked toast and Copy log reach the clipboard")


asyncio.run(main())
asyncio.run(toast_is_plain_text())
asyncio.run(copy_text())
