"""Firmware-update notifications (same behaviour as the old StarlinkUpdateWatch).

UpdateWatcher turns successive dish get_status responses into at most one notification per
stage of an update "episode":
  1. detected  - an update is pending; when the dish will reboot to apply it
  2. reminder  - reboot_reminder_hours before that reboot (persistent: stays on screen)
  3. after     - "updated old -> new", "restarted" (same version) or "update FAILED"
State is persisted (data dir) so restarts of the app never repeat a notification.

Reboot time: the dish's own reboot_scheduled_utc_time when it reports one (observed);
otherwise predicted like the old app - the first occurrence of the configured reboot hour
(dish-local) after seconds_until_swupdate_reboot_possible.

Dispatch: Linux desktop notification (notify-send, else gdbus), Windows toast (PowerShell
WinRT, like the old app), optional ntfy push. Every notification is also stored as an event.
With require_click (default) desktop notifications never time out (Linux: critical urgency +
no expiry; Windows: "reminder" toast with an OK button). With sound (default) a sound plays:
Linux via the freedesktop sound theme (canberra-gtk-play, else pw-play/paplay), Windows via
the toast's own audio.
"""
from __future__ import annotations

import datetime as dt
import json
import logging
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Callable, Optional
from xml.sax.saxutils import escape

import httpx

from .config import REPO_ROOT

log = logging.getLogger("notify")

PENDING = {"FETCHING", "PRE_CHECK", "WRITING", "POST_CHECK", "REBOOT_REQUIRED"}
ICON = REPO_ROOT / "src-tauri" / "icons" / "128x128.png"


# ---------------------------------------------------------------- reboot prediction
def reboot_time(status: dict, now: float) -> tuple[Optional[float], str]:
    """(unix time of the update reboot or None, how it was obtained: scheduled|predicted)."""
    st = update_state(status)
    if st not in PENDING:
        return None, ""
    sched = (status.get("software_update_stats") or {}).get("reboot_scheduled_utc_time")
    try:
        sched = float(sched) if sched not in (None, "", "0") else None
    except (TypeError, ValueError):
        sched = None
    if sched and sched > now - 3600:
        return sched, "scheduled"
    info = status.get("device_info") or {}
    offset = int(info.get("utc_offset_s") or 0)
    hour = int((status.get("config") or {}).get("swupdate_reboot_hour") or 0)
    secs = int(status.get("seconds_until_swupdate_reboot_possible", -1) or -1)
    possible = now + max(secs, 0)
    local = dt.datetime.fromtimestamp(possible + offset, dt.timezone.utc)
    cand = local.replace(hour=hour, minute=0, second=0, microsecond=0)
    if cand < local:
        cand += dt.timedelta(days=1)
    return cand.timestamp() - offset, "predicted"


def update_state(status: dict) -> str:
    return (status.get("software_update_state")
            or (status.get("software_update_stats") or {}).get("software_update_state") or "UNKNOWN")


def fmt_when(ts: float, now: Optional[float] = None) -> str:
    t = dt.datetime.fromtimestamp(ts).astimezone()
    today = dt.datetime.fromtimestamp(now or time.time()).astimezone().date()
    day = ("today" if t.date() == today else "tomorrow" if t.date() == today + dt.timedelta(days=1)
           else t.strftime("%a %d %b"))
    return f"{day} {t:%H:%M}"


# ---------------------------------------------------------------- episode logic
class UpdateWatcher:
    def __init__(self, state_file: Path, send: Callable[[str, str, bool, str], None],
                 lead_hours: Callable[[], float]):
        self.file = state_file
        self.send = send
        self.lead_hours = lead_hours
        try:
            self.st = json.loads(state_file.read_text(encoding="utf-8"))
        except Exception:
            self.st = {}

    def _save(self):
        try:
            self.file.parent.mkdir(parents=True, exist_ok=True)
            self.file.write_text(json.dumps(self.st, indent=1), encoding="utf-8")
        except OSError as e:
            log.warning("cannot save notification state: %s", e)

    def check(self, status: dict, now: Optional[float] = None) -> Optional[dict]:
        """Process one get_status response; returns the current update outlook (for the UI)."""
        now = now or time.time()
        info = status.get("device_info") or {}
        ver = info.get("software_version") or "?"
        uptime = int((status.get("device_state") or {}).get("uptime_s") or 0)
        state = update_state(status)
        st, changed = self.st, False

        # 3) after the reboot
        if st.get("version") and ver != st["version"]:
            self.send("Starlink updated \u2705", f"Firmware {st['version']} \u2192 {ver}. Dish is back online.",
                      False, "updated")
            st.pop("episode", None)
        elif st.get("uptime") and uptime < st["uptime"] and st.get("episode"):
            self.send("Starlink restarted", f"Dish rebooted (firmware still {ver}).", False, "restarted")
            if state not in PENDING:      # still pending after the reboot: same episode, no repeats
                st.pop("episode", None)
        if st.get("version") != ver or st.get("uptime") != uptime:
            changed = True
        st["version"], st["uptime"] = ver, uptime

        if state == "FAULTED" and st.get("faulted") != ver:
            self.send("Starlink update FAILED \u26a0", f"Software update faulted on {ver}. The dish may retry or restart.",
                      True, "failed")
            st["faulted"] = ver
            changed = True

        at, how = reboot_time(status, now)
        outlook = {"state": state, "version": ver, "reboot_at": at, "reboot_source": how or None}
        if at is None:
            if changed:
                self._save()
            return outlook
        key = f"{ver}@{dt.datetime.fromtimestamp(at, dt.timezone.utc):%Y%m%d}"
        ep = st.get("episode") or {}
        if ep.get("key") != key:
            ep = {"key": key, "detected": False, "reminded": False}
        hours = (at - now) / 3600
        when = fmt_when(at, now)
        approx = "at" if how == "scheduled" else "around"
        if not ep["detected"]:
            stage = ("downloaded and ready" if state == "REBOOT_REQUIRED"
                     else f"in progress ({state.replace('_', ' ').lower()})")
            self.send("Starlink firmware update pending",
                      f"Update {stage}. The dish will restart {approx} {when} (~{max(hours, 0):.1f} h). "
                      "Expect a few minutes offline.", False, "pending")
            ep["detected"] = True
        if not ep["reminded"] and hours <= self.lead_hours():
            self.send(f"\u26a0 Starlink restarts in ~{max(hours, 0):.1f} h",
                      f"Firmware update reboot {approx} {when}. Save your work, pause downloads and calls: "
                      "the internet will drop for a few minutes.", True, "reminder")
            ep["reminded"] = True
        st["episode"] = ep
        self._save()
        outlook.update(detected=ep["detected"], reminded=ep["reminded"])
        return outlook


# ---------------------------------------------------------------- dispatch
class Notifier:
    """Sends a notification to every enabled channel in a background thread (never blocks
    or fails a collector). `settings` is a callable returning the live NotificationsCfg."""

    def __init__(self, settings: Callable, on_sent: Optional[Callable[[dict], None]] = None):
        self.settings = settings
        self.on_sent = on_sent

    def send(self, title: str, body: str, persistent: bool = False, kind: str = "info") -> dict:
        cfg = self.settings()
        rec = {"ts": time.time(), "title": title, "body": body, "persistent": persistent, "kind": kind,
               "channels": {}}
        if not cfg.enabled and kind != "test":
            rec["channels"]["all"] = "disabled"
            return rec

        def run():
            if cfg.desktop:
                sticky = persistent or cfg.require_click
                rec["channels"]["desktop"] = _try(lambda: desktop(title, body, sticky, cfg.sound))
            if cfg.ntfy_topic:
                rec["channels"]["ntfy"] = _try(lambda: ntfy(cfg.ntfy_server, cfg.ntfy_topic, title, body, persistent))
            log.info("NOTIFY %s | %s | %s", title, body, rec["channels"])
            if self.on_sent:
                self.on_sent(rec)
        threading.Thread(target=run, name="notify", daemon=True).start()
        return rec


def _try(fn) -> str:
    try:
        fn()
        return "ok"
    except Exception as e:  # noqa: BLE001
        return f"failed: {type(e).__name__}: {e}"[:200]


SOUND = "dialog-warning"                      # freedesktop sound theme name
SOUND_FILES = ["/usr/share/sounds/freedesktop/stereo/dialog-warning.oga",
               "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga"]


def play_sound() -> None:
    """Linux: play the notification sound ourselves (Plasma ignores sound hints from
    non-KDE apps). libcanberra honours the user's sound theme and mute setting."""
    cg = shutil.which("canberra-gtk-play")
    if cg and subprocess.run([cg, "-i", SOUND, "-d", "Starlink Monitor"], capture_output=True,
                             timeout=15).returncode == 0:
        return
    f = next((x for x in SOUND_FILES if Path(x).exists()), None)
    for player in ("pw-play", "paplay"):
        exe = shutil.which(player)
        if exe and f and subprocess.run([exe, f], capture_output=True, timeout=15).returncode == 0:
            return
    raise RuntimeError("no sound player (canberra-gtk-play / pw-play / paplay) or sound file")


def desktop(title: str, body: str, persistent: bool, sound: bool = True) -> None:
    if sys.platform == "win32":
        return _toast(title, body, persistent, sound)
    if sound:
        threading.Thread(target=lambda: _try(play_sound), name="notify-sound", daemon=True).start()
    icon = str(ICON) if ICON.exists() else "network-wireless"
    ns = shutil.which("notify-send")
    if ns:
        args = [ns, "--app-name=Starlink Monitor", f"--icon={icon}",
                f"--urgency={'critical' if persistent else 'normal'}"]
        if persistent:
            args.append("--expire-time=0")                 # never expires: must be dismissed
        r = subprocess.run(args + [title, body], capture_output=True, timeout=20)
        if r.returncode == 0:
            return
    # no libnotify CLI: talk to org.freedesktop.Notifications directly (gdbus ships with glib)
    hints = "{'urgency': <byte %d>}" % (2 if persistent else 1)
    r = subprocess.run(["gdbus", "call", "--session", "--dest", "org.freedesktop.Notifications",
                        "--object-path", "/org/freedesktop/Notifications", "--method",
                        "org.freedesktop.Notifications.Notify", "Starlink Monitor", "0", icon, title, body,
                        "[]", hints, "0" if persistent else "-1"], capture_output=True, timeout=20)
    if r.returncode != 0:
        raise RuntimeError((r.stderr or b"").decode(errors="replace").strip()[:150] or "gdbus failed")


APP_ID = "space.lpenna.starlinkmonitor"     # tauri.conf.json "identifier"


_TOAST_LOCK = threading.Lock()


def _toast(title: str, body: str, persistent: bool, sound: bool = True) -> None:
    """One toast at a time: Windows rejects two toasts of the same app shown at the same moment
    from different processes (0x87AF0813 SQLITE_CONSTRAINT_UNIQUE in its notification store),
    so serialize and retry once."""
    with _TOAST_LOCK:
        try:
            _toast_once(title, body, persistent, sound)
        except RuntimeError:
            time.sleep(2)
            _toast_once(title, body, persistent, sound)
        time.sleep(1)


def _toast_once(title: str, body: str, persistent: bool, sound: bool) -> None:
    import os
    # "reminder" toasts stay on screen until the user clicks (needs at least one button)
    scenario = ' scenario="reminder"' if persistent else ""
    actions = ('<actions><action content="OK" arguments="dismiss" activationType="system"/></actions>'
               if persistent else "")
    audio = ('<audio src="ms-winsoundevent:Notification.Reminder" loop="false"/>' if sound
             else '<audio silent="true"/>')
    xml = (f'<toast{scenario} duration="long"><visual><binding template="ToastGeneric">'
           f"<text>{escape(title)}</text><text>{escape(body)}</text></binding></visual>{actions}{audio}</toast>")
    ps = ("[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime] | Out-Null;"
          "[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom, ContentType=WindowsRuntime] | Out-Null;"
          "$x = New-Object Windows.Data.Xml.Dom.XmlDocument; $x.LoadXml($env:SM_TOAST);"
          # Show the toast as "Starlink Monitor": the installer registers this AppUserModelID on
          # its Start-menu shortcut. Without it (dev runs) Windows drops such toasts, so fall back
          # to PowerShell's own ID.
          f"$app = '{APP_ID}'; if (-not (Get-StartApps | Where-Object AppID -eq $app)) "
          "{ $app = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe' };"
          "[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app).Show("
          "[Windows.UI.Notifications.ToastNotification]::new($x))")
    r = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", ps],
                       env={**os.environ, "SM_TOAST": xml}, capture_output=True, timeout=30,
                       creationflags=0x08000000)          # CREATE_NO_WINDOW
    if r.returncode != 0:
        raise RuntimeError((r.stderr or b"").decode(errors="replace").strip()[:150])


def ntfy(server: str, topic: str, title: str, body: str, urgent: bool) -> None:
    r = httpx.post(f"{server.rstrip('/')}/{topic}", content=body.encode("utf-8"), timeout=15,
                   headers={"Title": title.encode("utf-8"), "Priority": "urgent" if urgent else "default",
                            "Tags": "satellite_antenna"})
    r.raise_for_status()
