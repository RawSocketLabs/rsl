"""GStreamer seek worker for dashcheck.py, run with the host PyGObject installation."""

import hashlib
import json
import sys

import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gst


def ready(player):
    state, _, _ = player.get_state(10 * Gst.SECOND)
    if state != Gst.StateChangeReturn.SUCCESS:
        error = player.get_bus().pop_filtered(Gst.MessageType.ERROR)
        raise RuntimeError(error.parse_error() if error else state)


def sample(sink):
    frame = sink.emit("try-pull-preroll", 10 * Gst.SECOND)
    if not frame:
        raise RuntimeError("no decoded frame at the seek target")
    buf = frame.get_buffer()
    return hashlib.sha256(buf.extract_dup(0, buf.get_size())).hexdigest()


def main():
    port, targets = json.load(sys.stdin)
    Gst.init(None)
    player = Gst.ElementFactory.make("playbin3")
    player.set_property("uri", f"http://127.0.0.1:{int(port)}/index.mpd")
    sink = Gst.ElementFactory.make("appsink")
    sink.set_property("caps", Gst.Caps.from_string("video/x-raw,format=I420"))
    sink.set_property("sync", False)
    sink.set_property("max-buffers", 1)
    player.set_property("video-sink", sink)
    player.set_property("audio-sink", Gst.ElementFactory.make("fakesink"))
    try:
        player.set_state(Gst.State.PAUSED)
        ready(player)
        frames = [sample(sink)]
        for at in targets:
            flags = Gst.SeekFlags.FLUSH | Gst.SeekFlags.ACCURATE
            if not player.seek_simple(Gst.Format.TIME, flags, at):
                raise RuntimeError(f"seek to {at} ns rejected")
            ready(player)
            frames.append(sample(sink))
        json.dump(frames, sys.stdout)
    finally:
        player.set_state(Gst.State.NULL)


if __name__ == "__main__":
    main()
