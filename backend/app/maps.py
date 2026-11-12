"""Map backdrop for the sky plot, warped into the plot's own projection.

Every pixel of the polar sky plot is a direction (azimuth, elevation). For the backdrop we
show the ground point directly below that direction at the Starlink shell altitude, so a
satellite dot sits over the place it is flying above (exact for satellites at SHELL_KM; others
are slightly offset). Zenith = the dish, horizon = ~2700 km away.

Tiles come from the selected provider, are cached on disk (refreshed after 30 days, per the
providers' usage policies) and only a few dozen are needed; the warped image is cached per
(style, size, location). Attribution is returned with the image and drawn on the plot.
"""
from __future__ import annotations

import asyncio
import hashlib
import io
import logging
import math
import time
from collections import OrderedDict
from pathlib import Path

import httpx
import numpy as np
from PIL import Image

log = logging.getLogger("maps")

SHELL_KM = 550.0
EARTH_KM = 6371.0
TILE = 256
UA = "starlink-monitor/0.1 (personal desktop app; local tile cache)"
TILE_MAX_AGE = 30 * 86400

STYLES = {
    "satellite": {"url": "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}",
                  "attribution": "Imagery © Esri, Maxar, Earthstar Geographics, and the GIS User Community",
                  "max_zoom": 17, "dim": 0.30},
    "street": {"url": "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
               "attribution": "© OpenStreetMap contributors", "max_zoom": 17, "dim": 0.45},
    # CARTO dark_all now answers "API KEY REQUIRED" placeholder tiles (HTTP 200) - Esri's dark
    # grey canvas needs no key
    "dark": {"url": "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Base/MapServer/tile/{z}/{y}/{x}",
             "attribution": "© Esri, HERE, Garmin, © OpenStreetMap contributors", "max_zoom": 16, "dim": 0.0},
}


# ---------------------------------------------------------------- geometry
def plot_to_ground(size: int, lat0: float, lon0: float, shell_km: float = SHELL_KM, margin_px: float = 0.0,
                   zoom: float = 1.0, ox: float = 0.0, oy: float = 0.0):
    """For a size x size plot (same layout as the sky canvas): ground lat/lon (deg) per pixel
    and a mask of pixels inside the horizon circle.

    zoom/ox/oy describe the canvas view: the unzoomed plot point (c + ox, c + oy) is shown at
    the canvas centre, magnified `zoom` times (ox, oy in unzoomed plot pixels, y down)."""
    c = size / 2
    R = size / 2 - margin_px
    yy, xx = np.mgrid[0:size, 0:size].astype(np.float64) + 0.5
    bx = (xx - c) / zoom + c + ox                # canvas pixel -> unzoomed plot pixel
    by = (yy - c) / zoom + c + oy
    dx, dy = bx - c, c - by                      # east right, north up
    r = np.hypot(dx, dy)
    inside = r <= R
    el = np.radians(90.0 * (1 - np.minimum(r, R) / R))
    az = np.arctan2(dx, dy)                      # clockwise from north
    # Earth central angle between observer and the point below the line of sight at shell height
    psi = np.arccos(np.clip(EARTH_KM / (EARTH_KM + shell_km) * np.cos(el), -1, 1)) - el
    p1, l1 = math.radians(lat0), math.radians(lon0)
    lat = np.arcsin(np.sin(p1) * np.cos(psi) + np.cos(p1) * np.sin(psi) * np.cos(az))
    lon = l1 + np.arctan2(np.sin(az) * np.sin(psi) * np.cos(p1), np.cos(psi) - np.sin(p1) * np.sin(lat))
    lon = (np.degrees(lon) + 540) % 360 - 180
    return np.degrees(lat), lon, inside


def mercator_px(lat, lon, z):
    n = TILE * 2 ** z
    lat = np.clip(lat, -85.0511, 85.0511)
    x = (lon + 180.0) / 360.0 * n
    y = (1 - np.log(np.tan(np.radians(lat)) + 1 / np.cos(np.radians(lat))) / math.pi) / 2 * n
    return x, y


def needed_zoom(lat, lon, max_zoom: int) -> np.ndarray:
    """Per pixel, the zoom whose map resolution matches the ground distance between adjacent
    plot pixels (fine near the zenith, coarse near the horizon)."""
    la, lo = np.radians(lat), np.radians(lon)
    # ground distance to the right/below neighbour (haversine), metres
    def dist(a1, o1, a2, o2):
        h = np.sin((a2 - a1) / 2) ** 2 + np.cos(a1) * np.cos(a2) * np.sin((o2 - o1) / 2) ** 2
        return 2 * EARTH_KM * 1000 * np.arcsin(np.sqrt(np.clip(h, 0, 1)))
    dxm = dist(la[:, :-1], lo[:, :-1], la[:, 1:], lo[:, 1:])
    dym = dist(la[:-1], lo[:-1], la[1:], lo[1:])
    mpp = np.full(lat.shape, np.inf)
    mpp[:, :-1] = dxm
    mpp[:-1] = np.minimum(mpp[:-1], dym)
    mpp[-1], mpp[:, -1] = mpp[-2], mpp[:, -2]
    mpp = np.maximum(mpp, 1.0)
    z = np.log2(156543.03392 * np.cos(la) / mpp)
    return np.clip(np.ceil(z), 1, max_zoom).astype(int)


# ---------------------------------------------------------------- tiles
_DL_SEM: "asyncio.Semaphore | None" = None


def _download_sem() -> asyncio.Semaphore:
    """Process-wide limit on concurrent tile downloads (all styles, all callers)."""
    global _DL_SEM
    if _DL_SEM is None:
        _DL_SEM = asyncio.Semaphore(4)
    return _DL_SEM


class TileCache:
    def __init__(self, root: Path):
        self.root = root

    def path(self, style, z, x, y) -> Path:
        return self.root / "tiles" / style / str(z) / str(x) / f"{y}.img"

    async def get_many(self, style: str, keys: set[tuple[int, int, int]]) -> dict:
        out, todo = {}, []
        for k in keys:
            p = self.path(style, *k)
            if p.exists() and time.time() - p.stat().st_mtime < TILE_MAX_AGE:
                out[k] = p.read_bytes()
            else:
                todo.append(k)
        if todo:
            sem = _download_sem()                   # be gentle with the tile servers
            url = STYLES[style]["url"]
            async with httpx.AsyncClient(timeout=20, headers={"User-Agent": UA}, follow_redirects=True) as c:
                async def fetch(k):
                    z, x, y = k
                    async with sem:
                        try:
                            r = await c.get(url.format(z=z, x=x, y=y))
                            r.raise_for_status()
                        except Exception as e:
                            log.warning("tile %s %s failed: %s", style, k, e)
                            return
                    p = self.path(style, *k)
                    p.parent.mkdir(parents=True, exist_ok=True)
                    p.write_bytes(r.content)
                    out[k] = r.content
                await asyncio.gather(*(fetch(k) for k in todo))
            (log.info if len(todo) > 1 else log.debug)(
                "map tiles %s: %d cached, %d downloaded", style, len(keys) - len(todo), len(todo))
        return out


# ---------------------------------------------------------------- warp
_VIEW_CACHE: "OrderedDict[str, bytes]" = OrderedDict()     # zoomed views: in memory only
_VIEW_CACHE_MAX = 24
_RENDER_LOCK = asyncio.Lock()                                # one warp at a time (tile servers!)


async def render(cache_dir: Path, style: str, size: int, lat0: float, lon0: float,
                 margin_px: float = 0.0, shell_km: float = SHELL_KM,
                 zoom: float = 1.0, ox: float = 0.0, oy: float = 0.0) -> bytes:
    """Warped RGBA PNG (size x size) of the given view, transparent outside the horizon circle.
    The full view (zoom 1) is cached on disk; zoomed views in a small in-memory LRU."""
    if style not in STYLES:
        raise KeyError(style)
    full = zoom <= 1.0001
    if full:
        zoom, ox, oy = 1.0, 0.0, 0.0
    key = hashlib.sha1(f"{style}|{size}|{lat0:.6f}|{lon0:.6f}|{margin_px:.2f}|{shell_km}|"
                       f"{zoom:.4f}|{ox:.2f}|{oy:.2f}|v2".encode()).hexdigest()[:16]
    out_path = cache_dir / "warped" / f"{style}-{size}-{key}.png"
    if full and out_path.exists() and time.time() - out_path.stat().st_mtime < TILE_MAX_AGE:
        return out_path.read_bytes()
    if not full and key in _VIEW_CACHE:
        _VIEW_CACHE.move_to_end(key)
        return _VIEW_CACHE[key]
    async with _RENDER_LOCK:
        png = await _render(cache_dir, style, size, lat0, lon0, margin_px, shell_km, zoom, ox, oy)
    if full:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_bytes(png)
    else:
        _VIEW_CACHE[key] = png
        while len(_VIEW_CACHE) > _VIEW_CACHE_MAX:
            _VIEW_CACHE.popitem(last=False)
    return png


async def _render(cache_dir, style, size, lat0, lon0, margin_px, shell_km, zoom, ox, oy) -> bytes:
    ss = 2                                              # 2x supersampling, then downscale
    S = size * ss
    lat, lon, inside = await asyncio.to_thread(plot_to_ground, S, lat0, lon0, shell_km, margin_px * ss,
                                               zoom, ox * ss, oy * ss)
    zoom = await asyncio.to_thread(needed_zoom, lat, lon, STYLES[style]["max_zoom"])

    # which tiles are needed, per zoom level
    pix = {}
    keys: set[tuple[int, int, int]] = set()
    for z in np.unique(zoom[inside]):
        sel = inside & (zoom == z)
        x, y = mercator_px(lat[sel], lon[sel], int(z))
        n = 2 ** int(z)
        tx, ty = (np.floor(x / TILE).astype(int) % n), np.clip(np.floor(y / TILE).astype(int), 0, n - 1)
        pix[int(z)] = (sel, x, y, tx, ty)
        keys |= {(int(z), int(a), int(b)) for a, b in set(zip(tx.tolist(), ty.tolist()))}
    tiles = await TileCache(cache_dir).get_many(style, keys)

    def compose() -> bytes:
        rgb = np.zeros((S, S, 3), dtype=np.uint8)
        alpha = np.zeros((S, S), dtype=np.uint8)
        decoded: dict = {}
        for z, (sel, x, y, tx, ty) in pix.items():
            ys, xs = np.nonzero(sel)
            px = (np.floor(x).astype(int) % TILE)
            py = np.clip(np.floor(y).astype(int) - ty * TILE, 0, TILE - 1)
            for (a, b) in set(zip(tx.tolist(), ty.tolist())):
                data = tiles.get((z, a, b))
                if data is None:
                    continue
                if (z, a, b) not in decoded:
                    decoded[(z, a, b)] = np.asarray(Image.open(io.BytesIO(data)).convert("RGB"))
                img = decoded[(z, a, b)]
                m = (tx == a) & (ty == b)
                rgb[ys[m], xs[m]] = img[py[m], px[m]]
                alpha[ys[m], xs[m]] = 255
        im = Image.fromarray(np.dstack([rgb, alpha]), "RGBA").resize((size, size), Image.LANCZOS)
        buf = io.BytesIO()
        im.save(buf, "PNG", optimize=True)
        return buf.getvalue()

    return await asyncio.to_thread(compose)
