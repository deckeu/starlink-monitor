"""Configuration: shipped defaults + per-user TOML overrides, validated with pydantic.

The Settings screen edits the user file through PUT /api/settings. Example coordinates are
never assumed: if the location is not known, location-dependent features report
"unavailable" instead of computing against a made-up position.
"""
from __future__ import annotations

import os
import sys
import tomllib
from pathlib import Path
from typing import Literal, Optional

from pydantic import BaseModel, Field, model_validator

APP_ID = "starlink-monitor"
VERSION = "0.1.3"
# packaged sidecar (PyInstaller): data files live under sys._MEIPASS, laid out like the repo
REPO_ROOT = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parents[2]))
DEFAULT_TOML = REPO_ROOT / "config" / "default.toml"


# ---------------------------------------------------------------- OS directories
def _env_dir(var: str, fallback: Path) -> Path:
    v = os.environ.get(var)
    return Path(v) if v else fallback


def config_dir() -> Path:
    if sys.platform == "win32":
        return _env_dir("APPDATA", Path.home() / "AppData" / "Roaming") / APP_ID
    return _env_dir("XDG_CONFIG_HOME", Path.home() / ".config") / APP_ID


def data_dir() -> Path:
    """Runtime data (SQLite, orbital cache, logs) - never inside the repo/install folder."""
    if os.environ.get("STARLINK_MONITOR_DATA_DIR"):
        return Path(os.environ["STARLINK_MONITOR_DATA_DIR"])
    if sys.platform == "win32":
        return _env_dir("LOCALAPPDATA", Path.home() / "AppData" / "Local") / APP_ID
    return _env_dir("XDG_DATA_HOME", Path.home() / ".local" / "share") / APP_ID


def user_config_file() -> Path:
    if os.environ.get("STARLINK_MONITOR_CONFIG"):
        return Path(os.environ["STARLINK_MONITOR_CONFIG"])
    return config_dir() / "config.toml"


# ---------------------------------------------------------------- schema
class ApplicationCfg(BaseModel):
    name: str = "Starlink Monitor"
    environment: Literal["development", "production"] = "development"


class DishCfg(BaseModel):
    host: str = "192.168.100.1"
    port: int = Field(9200, ge=1, le=65535)
    poll_interval_seconds: float = Field(5, ge=0.01, le=3600)   # 0.01 s = as fast as the dish answers
    persist_interval_seconds: float = Field(30, ge=1, le=3600)
    timeout_seconds: float = Field(4, ge=0.5, le=60)
    extended_status: bool = True


class LocationCfg(BaseModel):
    source: Literal["dish", "manual"] = "dish"
    latitude: Optional[float] = Field(None, ge=-90, le=90)
    longitude: Optional[float] = Field(None, ge=-180, le=180)
    altitude_m: Optional[float] = Field(None, ge=-500, le=9000)

    @model_validator(mode="after")
    def _manual_complete(self):
        if self.source == "manual" and (self.latitude is None or self.longitude is None):
            raise ValueError("manual location needs latitude and longitude")
        return self


class SatelliteCfg(BaseModel):
    provider: Literal["celestrak"] = "celestrak"
    url: str
    fallback_url: str = ""
    refresh_interval_hours: float = Field(3, ge=0.5, le=48)
    minimum_elevation_degrees: float = Field(10, ge=0, le=89)
    position_update_interval_seconds: float = Field(5, ge=1, le=300)
    persist_interval_seconds: float = Field(60, ge=5, le=3600)


class NetworkCfg(BaseModel):
    enabled: bool = True
    poll_interval_seconds: float = Field(5, ge=1, le=3600)
    gateway: str = ""
    external_host: str = "1.1.1.1"
    dns_server: str = "1.1.1.1"
    dns_query: str = "starlink.com"
    loss_window: int = Field(60, ge=5, le=3600)
    throughput_enabled: bool = False          # opt-in: each test transfers real data
    throughput_interval_hours: float = Field(6, ge=1, le=168)
    throughput_download_mb: float = Field(25, ge=1, le=500)
    throughput_upload_mb: float = Field(10, ge=0, le=200)


class WeatherCfg(BaseModel):
    enabled: bool = True
    refresh_interval_minutes: float = Field(15, ge=5, le=1440)


class NotificationsCfg(BaseModel):
    enabled: bool = True                     # firmware-update notifications
    desktop: bool = True                     # Linux desktop notification / Windows toast
    reboot_reminder_hours: float = Field(3, ge=0.25, le=48)
    sound: bool = True                       # play a sound with each notification
    require_click: bool = True               # notifications stay until dismissed
    ntfy_server: str = "https://ntfy.sh"     # optional phone push (off while topic is empty)
    ntfy_topic: str = ""


class AlignmentCfg(BaseModel):
    enabled: bool = True                     # alignment history sampling
    sample_interval_seconds: float = Field(0.5, ge=0.1, le=300)
    full_resolution_hours: float = Field(3, ge=0.5, le=48)     # then 15 s averages
    medium_resolution_hours: float = Field(48, ge=1, le=720)   # then 5 min averages
    optimal_band_deg: float = Field(1.0, ge=0.1, le=10)        # calibration "optimal" band


class DatabaseCfg(BaseModel):
    retention_days: int = Field(30, ge=1, le=3650)            # detailed samples
    rollup_retention_days: int = Field(365, ge=1, le=36500)   # hourly aggregates of older data


class Settings(BaseModel):
    application: ApplicationCfg = ApplicationCfg()
    dish: DishCfg = DishCfg()
    location: LocationCfg = LocationCfg()
    satellite: SatelliteCfg
    network: NetworkCfg = NetworkCfg()
    weather: WeatherCfg = WeatherCfg()
    database: DatabaseCfg = DatabaseCfg()
    notifications: NotificationsCfg = NotificationsCfg()
    alignment: AlignmentCfg = AlignmentCfg()


# ---------------------------------------------------------------- load / save
def _deep_merge(base: dict, over: dict) -> dict:
    out = dict(base)
    for k, v in over.items():
        out[k] = _deep_merge(out[k], v) if isinstance(v, dict) and isinstance(out.get(k), dict) else v
    return out


def load_settings() -> Settings:
    data = tomllib.loads(DEFAULT_TOML.read_text(encoding="utf-8"))
    uf = user_config_file()
    if uf.exists():
        data = _deep_merge(data, tomllib.loads(uf.read_text(encoding="utf-8")))
    return Settings.model_validate(data)


def _toml_value(v) -> str:
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, (int, float)):
        return repr(v)
    s = str(v).replace("\\", "\\\\").replace('"', '\\"')
    return f'"{s}"'


def save_user_settings(s: Settings) -> Path:
    """Write the full validated settings as the user's TOML (None values are omitted)."""
    lines = ["# Starlink Monitor user settings - written by the Settings screen", ""]
    for section, model in s.model_dump().items():
        lines.append(f"[{section}]")
        for k, v in model.items():
            if v is not None:
                lines.append(f"{k} = {_toml_value(v)}")
        lines.append("")
    path = user_config_file()
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text("\n".join(lines), encoding="utf-8")
    tmp.replace(path)
    return path
