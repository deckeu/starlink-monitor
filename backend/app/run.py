"""Backend entry point (also the PyInstaller entry for the packaged sidecar).

Production handshake (spec §2/§9.2): bind 127.0.0.1 on an OS-assigned port, read the
per-launch token from the STARLINK_MONITOR_TOKEN environment variable (not argv, which other
users can read), then print ONE line to stdout for the Tauri shell:

    STARLINK_BACKEND_READY {"port": 43117, "pid": 1234, "version": "0.1.0"}

Development:  python -m app.run --dev     (fixed port 8765, token "dev")
"""
from __future__ import annotations

import argparse
import asyncio
import json
import logging
import logging.handlers
import os
import secrets
import signal
import socket
import sys

import uvicorn

from .config import VERSION, data_dir
from .main import create_app


class RedactTokens(logging.Filter):
    """Never let the per-launch token reach a log file (e.g. uvicorn's WebSocket lines)."""
    import re as _re
    _pat = _re.compile(r"(token=)[^&\s\"']+", _re.I)

    def filter(self, record):
        msg = record.getMessage()
        if "token=" in msg.lower():
            record.msg, record.args = self._pat.sub(r"\1<redacted>", msg), None
        return True


def _ensure_std_streams():
    """A Windows backend started by a GUI app (desktop shortcut, no console) can have no valid
    stdout/stderr: Python then sets them to None and the first write crashes. Point them at
    the devnull device (stdout is normally a pipe to the shell and stays as it is)."""
    for name in ("stdout", "stderr"):
        if getattr(sys, name) is None:
            setattr(sys, name, open(os.devnull, "w", encoding="utf-8"))
    for st in (sys.stdout, sys.stderr):          # never die on a non-ASCII log line (cp1252 consoles)
        try:
            st.reconfigure(errors="backslashreplace")
        except Exception:
            pass


def _check_websocket_support():
    """The panel's live connection is a WebSocket; without a WS library uvicorn just rejects
    every upgrade ("Unsupported upgrade request") and the panel waits forever. Fail loudly."""
    try:
        import websockets  # noqa: F401
    except ImportError:
        try:
            import wsproto  # noqa: F401
        except ImportError:
            logging.getLogger("backend").critical(
                "no WebSocket library (websockets/wsproto) - the panel cannot connect; broken build")
            raise SystemExit(3)


def setup_logging():
    _ensure_std_streams()
    d = data_dir() / "logs"
    d.mkdir(parents=True, exist_ok=True)
    handler = logging.handlers.RotatingFileHandler(d / "backend.log", maxBytes=2_000_000, backupCount=3,
                                                   encoding="utf-8")   # Windows default (cp1252) can't write e.g. "⚠"
    stream = logging.StreamHandler(sys.stderr)
    for h in (handler, stream):
        h.addFilter(RedactTokens())
    logging.basicConfig(level=logging.INFO, handlers=[handler, stream],
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s")


def _alive(pid: int) -> bool:
    if sys.platform == "win32":
        import ctypes
        h = ctypes.windll.kernel32.OpenProcess(0x1000, False, pid)   # QUERY_LIMITED_INFORMATION
        if not h:
            return False
        code = ctypes.c_ulong()
        ctypes.windll.kernel32.GetExitCodeProcess(h, ctypes.byref(code))
        ctypes.windll.kernel32.CloseHandle(h)
        return code.value == 259                                      # STILL_ACTIVE
    return os.getppid() == pid          # re-parented (shell gone) = orphaned; also immune to PID reuse


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--dev", action="store_true", help="fixed port 8765 and token 'dev'")
    ap.add_argument("--port", type=int, default=None)
    args = ap.parse_args(argv)
    setup_logging()
    _check_websocket_support()

    if args.dev:
        token, port = os.environ.get("STARLINK_MONITOR_TOKEN", "dev"), args.port or 8765
    else:
        token = os.environ.get("STARLINK_MONITOR_TOKEN") or secrets.token_urlsafe(32)
        port = args.port or 0

    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", port))                 # loopback only
    port = sock.getsockname()[1]

    app = create_app(token)
    # access_log off: the WebSocket URL carries the per-launch token and must never be logged
    config = uvicorn.Config(app, log_config=None, access_log=False, ws_ping_interval=20, lifespan="on")
    server = uvicorn.Server(config)
    app.state.request_shutdown = lambda: setattr(server, "should_exit", True)

    async def serve():
        task = asyncio.create_task(server.serve(sockets=[sock]))
        while not server.started and not task.done():
            await asyncio.sleep(0.05)
        if server.started:
            info = {"port": port, "pid": os.getpid(), "version": VERSION}
            if not os.environ.get("STARLINK_MONITOR_TOKEN"):
                info["token"] = token                # only when we generated it ourselves
            print("STARLINK_BACKEND_READY " + json.dumps(info), flush=True)
            parent = os.environ.get("STARLINK_MONITOR_PARENT_PID")
            if parent:
                asyncio.create_task(watch_parent(int(parent)))
        await task

    async def watch_parent(pid: int):
        """Shut down gracefully when the desktop shell that launched us is gone."""
        while not server.should_exit:
            await asyncio.sleep(2)
            if not _alive(pid):
                logging.getLogger("backend").warning("parent process %s gone - shutting down", pid)
                server.should_exit = True

    # graceful shutdown on SIGTERM/SIGINT (uvicorn handles these; also exit if parent stdin closes)
    if sys.platform != "win32":
        signal.signal(signal.SIGHUP, lambda *_: setattr(server, "should_exit", True))
    asyncio.run(serve())


if __name__ == "__main__":
    main()
