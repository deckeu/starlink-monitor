"""In-memory live state + WebSocket fan-out.

Collectors publish here; the hub keeps the latest snapshot per topic for REST, and pushes
messages to each WebSocket client through its own bounded queue. A slow client only loses
its own oldest messages - it can never block collectors or other clients.
"""
from __future__ import annotations

import asyncio
import time
from typing import Any


class Hub:
    def __init__(self, client_queue_size: int = 200):
        self.latest: dict[str, Any] = {}
        self._clients: set[asyncio.Queue] = set()
        self._size = client_queue_size

    def subscribe(self) -> asyncio.Queue:
        q: asyncio.Queue = asyncio.Queue(self._size)
        self._clients.add(q)
        return q

    def unsubscribe(self, q: asyncio.Queue) -> None:
        self._clients.discard(q)

    def publish(self, topic: str, data: Any, keep: bool = True) -> None:
        msg = {"topic": topic, "ts": time.time(), "data": data}
        if keep:
            self.latest[topic] = msg
        for q in list(self._clients):
            if q.full():
                try:
                    q.get_nowait()          # drop this client's oldest message
                except asyncio.QueueEmpty:
                    pass
            try:
                q.put_nowait(msg)
            except asyncio.QueueFull:
                pass

    @property
    def client_count(self) -> int:
        return len(self._clients)
