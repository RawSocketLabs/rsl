"""Loopback HTTP and PyAV checks shared by the HLS and DASH scripts."""

import contextlib
import hashlib
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import av


class Media(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_HEAD(self):
        self.reply(False)

    def do_GET(self):
        self.reply(True)

    def reply(self, body):
        item = self.server.resources.get(self.path)
        if item is None:
            self.send_error(404)
            return
        content, mime = item
        size = len(content)
        first, end = 0, size
        requested = self.headers.get("Range")
        if requested is not None:
            match = re.fullmatch(r"bytes=([0-9]{1,20})-([0-9]{0,20})", requested)
            if not match:
                self.send_error(416)
                return
            first = int(match[1])
            if match[2]:
                end = min(size, int(match[2]) + 1)
            if first >= end:
                self.send_error(416)
                return
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {first}-{end-1}/{size}")
            if body and self.path == self.server.media:
                self.server.ranges.append((first, end))
        else:
            self.send_response(200)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(end - first))
        self.end_headers()
        if body:
            with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                self.wfile.write(content[first:end])


@contextlib.contextmanager
def serve(resources, index, media=None):
    """Expose a fixed set of in-memory objects and record ranges for one of them."""
    with ThreadingHTTPServer(("127.0.0.1", 0), Media) as server:
        server.resources = resources
        server.media = media
        server.ranges = []
        thread = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}{index}", server.ranges
        finally:
            server.shutdown()
            thread.join()


def decode(source, *, pictures_only=False):
    """Hash decoded planes without padding. Keep order within each stream."""
    pictures, sound = [], []
    packets = {}
    samples = 0
    with av.open(source, timeout=10) as reader:
        data = reader.demux(video=0) if pictures_only else reader.demux()
        for packet in data:
            if packet.size:
                pts = packet.pts * packet.time_base if packet.pts is not None else None
                dts = packet.dts * packet.time_base if packet.dts is not None else None
                duration = packet.duration * packet.time_base if packet.duration else None
                digest = hashlib.sha256(bytes(packet)).digest()
                packets.setdefault(packet.stream.type, []).append((pts, dts, digest, duration))
            for frame in packet.decode():
                digest = hashlib.sha256(frame.to_ndarray().tobytes()).digest()
                if isinstance(frame, av.VideoFrame):
                    pictures.append((frame.width, frame.height, frame.format.name, digest))
                else:
                    samples += frame.samples
                    sound.append((frame.sample_rate, frame.samples, frame.layout.name, digest))
    assert pictures or sound, "no decoded frames"
    return pictures, sound, samples, packets
