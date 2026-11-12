"""In-memory live state + WebSocket fan-out.

Collectors publish here; the hub keeps the latest snapshot per topic for REST, and pushes
messages to each WebSocket client through its own bounded queue. A slow client only loses
its own oldest messages - it can never block collectors or other clients.

Opt-in topics (OPTIONAL_TOPICS) are only delivered to clients that subscribed to them, and
their producers only run while at least one client wants them.
"""
from __future__ import annotations

import asyncio
import time
from typing import Any

OPTIONAL_TOPICS = {"sky", "calib"}           # high-rate feeds, only while a screen needs them


class Client:
    def __init__(self, size: int):
        self.queue: asyncio.Queue = asyncio.Queue(size)
        self.topics: set[str] = set()


class Hub:
    def __init__(self, client_queue_size: int = 200):
        self.latest: dict[str, Any] = {}
        self._clients: set[Client] = set()
        self._size = client_queue_size
        self.optional_changed = asyncio.Event()

    def subscribe(self) -> Client:
        c = Client(self._size)
        self._clients.add(c)
        return c

    def unsubscribe(self, c: Client) -> None:
        self._clients.discard(c)
        self.optional_changed.set()

    def set_topic(self, c: Client, topic: str, on: bool) -> None:
        if topic not in OPTIONAL_TOPICS:
            return
        (c.topics.add if on else c.topics.discard)(topic)
        self.optional_changed.set()

    def wanted(self, topic: str) -> bool:
        return any(topic in c.topics for c in self._clients)

    def publish(self, topic: str, data: Any, keep: bool = True) -> None:
        msg = {"topic": topic, "ts": time.time(), "data": data}
        optional = topic in OPTIONAL_TOPICS
        if keep and not optional:
            self.latest[topic] = msg
        for c in list(self._clients):
            if optional and topic not in c.topics:
                continue
            q = c.queue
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
