#!/usr/bin/env python3
"""Check media-opus against libopus, which has to be installed.

opuscheck.py <folder> [FILE.bit...]

Encodes noise, tones and clicks with libopus, with every frame length and bandwidth and many bit rates, and makes
packets that are random or damaged, of CELT, of SILK and of both at once, which is hybrid mode, and some that change
between them. Then it leaves some of them empty, as if they had got lost. There is also sound of three to eight channels,
and random packets of several streams. What the crate decodes of all that has to be
what libopus does, to a stereo and a mono output, or to all the channels there are: the same final range after every packet, and samples that differ by
less than a 20,000th of the loudest. So it has to be for any files named after the folder, such as the test vectors of
RFC 8251.

There is one exception. For the first 100 ms that are missing of CELT, a decoder repeats what it had. It works out how
from the samples before, and the last digit of those can change the result a lot: two builds of libopus differ as much
from one another as the crate does from either. So where that can happen, one in a hundred packets may be off by more
than a 100th of the loudest. This does not go for sound that only SILK made, which has to be the same.

Of random packets of SILK with gaps, less than one in 100,000 is off by a lot, and that is on purpose: `Energy::fade_in`
in `silk/loss.rs` says why. None of those here are.

The files in CLIPS are for the crate's own tests. Those make the packets of `many`, `many-speech` and `many-changes`
themselves.
"""

from array import array
from concurrent.futures import ProcessPoolExecutor
from ctypes import CDLL, byref, c_char_p, c_float, c_int, c_uint32, c_void_p, create_string_buffer, memmove
from ctypes.util import find_library
from pathlib import Path
import math
import random
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
RATE = 48000
MOST_SAMPLES = 5760

# How many samples are missing before a decoder certainly gives up on repeating what it had: 180 ms.
LONG_GAP = 8640

# From opus_defines.h, and opus_private.h for the mode.
VOICE, LOW_DELAY = 2048, 2051
SET_BITRATE, SET_BANDWIDTH, SET_FORCE_CHANNELS = 4002, 4008, 4022
SET_REDUNDANCY, SET_EXPECTED_LOSS, SET_PAUSES = 4012, 4014, 4016
SET_MODE, ONLY_SILK, HYBRID, ONLY_CELT = 11002, 1000, 1001, 1002
SET_NO_INVERSION, FINAL_RANGE = 4046, 4031
BANDWIDTHS = (1101, 1103, 1104, 1105)
SPEECH_BANDWIDTHS = (1101, 1102, 1103)
HYBRID_BANDWIDTHS = (1104, 1105)

# These are for the crate's own tests.
CLIPS = ("mixed", "random", "speech", "random-speech", "gaps", "hybrid", "random-hybrid", "surround")

# The first byte of a packet has one of 32 kinds of frames. These are those of SILK, of hybrid mode and of CELT.
SPEECH_KINDS = range(12)
HYBRID_KINDS = range(12, 16)
KINDS = range(16, 32)

# Packets of SILK for what is rare in random ones. This starts with a frame of CELT, which is only heard after a frame
# of SILK if CELT made the sound before, but always at the start of a stream.
STARTS_WITH_CELT = bytes.fromhex("003ec24baef88190f25101535b")

# The same for hybrid mode, where one in 4096 random packets has such a frame. In the next one it takes all the bytes that
# are left, and the third says that it has more than there are. The last ends with it, which is for a change to CELT.
HYBRID_STARTS_WITH_CELT = bytes.fromhex(
    "64161f301ac992548f1abdaa45db86c370fcf5d60ac918cbe1150fe18dced271de0212497ff4faaa8cec010f2f8d38f8e919161212"
)
EXACT_CELT = bytes.fromhex(
    "60b2fe1728c9d441b4001aacfd4c26db2b4fd2702cbccf15329c4161fb58843ca8"
    "cf93eb5cd7f15108d1eab4d4784fef435cc658ab41333c62a6760205d6182b917ecaefed"
)
TOO_LARGE_CELT = bytes.fromhex("703fce64c2c2a47ecaef1cea3685306a8697d0462466a5f9884706b1e988")
HYBRID_ENDS_WITH_CELT = bytes.fromhex("609ef5405c8b76b39bc2bb23b683270b712c3c7d307d126aa77b722987d4e91444")

# This has a pitch of 18 ms, which is the longest.
LONGEST_PITCH = bytes.fromhex(
    "1c6d56f562b946ccaaaec14d73914f52329e43717c440ce6787272b19e8b885aa8ebfe12b95bbb4f239f635321d9"
)

# The weights for stereo change by more than fits into 16 bits.
FAR_WEIGHTS = bytes.fromhex("34402e7a510f252be328d38653f1a7fd0977210aaeb6")

# And this has a filter whose sums do not fit into 32 bits, where the code in RFC 6716 has an overflow.
TOO_LARGE = bytes.fromhex(
    "58c9dd58dbc5743b4de3f0615e1a7d298e20289a02acf781a50e27fe13c6cbc4b4e8"
    "ad41412a44e8b96c5df687e5c2300a202ed620512e140a79fac459c5ef51feacf496"
)

# 20 ms without any sound.
SILENCE = bytes.fromhex("fcfffe")

# This repeats so little of the sound before that a number overflows if the next packet is empty. So it does in libopus.
WEAK_PITCH = bytes.fromhex("00c6e01b8bd1c2ee34566e")

opus = CDLL(find_library("opus") or "libopus.so.0")
opus.opus_encoder_create.restype = opus.opus_decoder_create.restype = c_void_p
for name in ("opus_multistream_surround_encoder_create", "opus_multistream_decoder_create"):
    getattr(opus, name).restype = c_void_p
opus.opus_multistream_encoder_ctl.argtypes = opus.opus_multistream_decoder_ctl.argtypes = [c_void_p, c_int]
opus.opus_multistream_encoder_destroy.argtypes = opus.opus_multistream_decoder_destroy.argtypes = [c_void_p]
opus.opus_multistream_encode_float.argtypes = [c_void_p, c_void_p, c_int, c_char_p, c_int]
opus.opus_multistream_decode_float.argtypes = [c_void_p, c_char_p, c_int, c_void_p, c_int, c_int]
opus.opus_encoder_ctl.argtypes = opus.opus_decoder_ctl.argtypes = [c_void_p, c_int]
opus.opus_encoder_destroy.argtypes = opus.opus_decoder_destroy.argtypes = [c_void_p]
opus.opus_encode_float.argtypes = [c_void_p, c_void_p, c_int, c_char_p, c_int]
opus.opus_decode_float.argtypes = [c_void_p, c_char_p, c_int, c_void_p, c_int, c_int]


class Encoder:
    """Encodes stereo in one of the three modes, one frame at a time."""

    def __init__(self, mode=ONLY_CELT):
        self.state = opus.opus_encoder_create(RATE, 2, LOW_DELAY if mode == ONLY_CELT else VOICE, byref(c_int()))
        if mode != ONLY_CELT:
            self.set(SET_MODE, mode)

    def __del__(self):
        opus.opus_encoder_destroy(self.state)

    def set(self, setting, value):
        if opus.opus_encoder_ctl(self.state, setting, c_int(value)) != 0:
            raise ValueError(f"setting {setting} can't be {value}")

    def encode(self, sound):
        out = create_string_buffer(1276)
        size = opus.opus_encode_float(self.state, sound.buffer_info()[0], len(sound) // 2, out, len(out))
        if size < 0:
            raise ValueError(f"libopus can't encode: {size}")
        return out.raw[:size]


class Decoder:
    """Decodes to this many channels, just as RFC 6716 says."""

    def __init__(self, channels):
        self.channels = channels
        self.state = opus.opus_decoder_create(RATE, channels, byref(c_int()))
        # By default, sound that is opposite in both channels is changed for a mono output.
        opus.opus_decoder_ctl(self.state, SET_NO_INVERSION, c_int(0))

    def __del__(self):
        opus.opus_decoder_destroy(self.state)

    def decode(self, packet):
        """The samples, and the final range."""
        sound = (c_float * (MOST_SAMPLES * self.channels))()
        count = opus.opus_decode_float(self.state, packet, len(packet), sound, MOST_SAMPLES, 0)
        if count < 0:
            raise ValueError(f"libopus can't decode: {count}")
        final = c_uint32()
        opus.opus_decoder_ctl(self.state, FINAL_RANGE, byref(final))
        return array("f", sound[: count * self.channels]), final.value

    def saved(self):
        size = opus.opus_decoder_get_size(self.channels)
        copy = create_string_buffer(size)
        memmove(copy, self.state, size)
        return copy

    def restore(self, copy):
        memmove(self.state, copy, len(copy))


class Layout:
    """How many streams there are, how many of them have two channels, and which decoded one each channel has."""

    def __init__(self, family, streams, pairs, sources):
        self.family, self.streams, self.pairs, self.sources = family, streams, pairs, bytes(sources)

    def head(self):
        """What containers store (RFC 7845 section 5.1)."""
        start = struct.pack("<8sBBHIhB", b"OpusHead", 1, len(self.sources), 0, RATE, 0, self.family)
        return start + bytes([self.streams, self.pairs]) + self.sources


class SurroundEncoder:
    """Encodes three to eight channels, one frame at a time."""

    def __init__(self, channels, bitrate):
        streams, pairs, sources = c_int(), c_int(), create_string_buffer(channels)
        settings = (byref(streams), byref(pairs), sources, 2049, byref(c_int()))
        self.state = opus.opus_multistream_surround_encoder_create(RATE, channels, 1, *settings)
        self.layout = Layout(1, streams.value, pairs.value, sources.raw)
        opus.opus_multistream_encoder_ctl(self.state, SET_BITRATE, c_int(bitrate))

    def __del__(self):
        opus.opus_multistream_encoder_destroy(self.state)

    def encode(self, sound):
        out = create_string_buffer(8 * 4000)
        count = len(sound) // len(self.layout.sources)
        size = opus.opus_multistream_encode_float(self.state, sound.buffer_info()[0], count, out, len(out))
        if size < 0:
            raise ValueError(f"libopus can't encode: {size}")
        return out.raw[:size]


class SurroundDecoder:
    """Decodes several streams, like Decoder does one."""

    def __init__(self, layout):
        self.channels = len(layout.sources)
        settings = (layout.streams, layout.pairs, layout.sources, byref(c_int()))
        self.state = opus.opus_multistream_decoder_create(RATE, self.channels, *settings)
        opus.opus_multistream_decoder_ctl(self.state, SET_NO_INVERSION, c_int(0))

    def __del__(self):
        opus.opus_multistream_decoder_destroy(self.state)

    def decode(self, packet):
        """The samples, and the final range."""
        sound = (c_float * (MOST_SAMPLES * self.channels))()
        count = opus.opus_multistream_decode_float(self.state, packet, len(packet), sound, MOST_SAMPLES, 0)
        if count < 0:
            raise ValueError(f"libopus can't decode: {count}")
        final = c_uint32()
        opus.opus_multistream_decoder_ctl(self.state, FINAL_RANGE, byref(final))
        return array("f", sound[: count * self.channels]), final.value


def sound(start, count, seed):
    """Stereo noise that comes and goes, a tone that slides, and a click now and then."""
    noise = random.Random(f"{seed}-{start}")
    samples = array("f")
    for at in range(start, start + count):
        time = at / RATE
        tone = 0.3 * math.sin(2 * math.pi * (220 + 400 * time) * time)
        hiss = 0.1 * (1 + math.sin(40 * time)) * noise.uniform(-1, 1)
        click = 0.5 if at % 1777 < 8 else 0.0
        samples.extend((tone + hiss + click, 0.7 * tone - 0.8 * hiss + click))
    return samples


def encoded(length, bandwidth, channels, bitrate, seconds):
    """Packets that all have the same settings."""
    encoder = Encoder()
    for setting, value in zip((SET_BANDWIDTH, SET_FORCE_CHANNELS, SET_BITRATE), (bandwidth, channels, bitrate)):
        encoder.set(setting, value)
    return [encoder.encode(sound(at, length, bitrate)) for at in range(0, int(seconds * RATE), length)]


def encoded_speech(length, bandwidth, channels, bitrate, loss, seconds):
    """Packets of SILK with the same settings, or of hybrid mode if the bandwidth needs that.

    If some are expected to get lost, each has the one before it as well.
    """
    encoder = Encoder(HYBRID if bandwidth in HYBRID_BANDWIDTHS else ONLY_SILK)
    settings = (SET_BANDWIDTH, SET_FORCE_CHANNELS, SET_BITRATE, SET_REDUNDANCY, SET_EXPECTED_LOSS)
    for setting, value in zip(settings, (bandwidth, channels, bitrate, int(loss > 0), loss)):
        encoder.set(setting, value)
    return [encoder.encode(sound(at, length, bitrate)) for at in range(0, int(seconds * RATE), length)]


def speech(steps=6):
    """A few packets of SILK, with other settings for every second one."""
    # An encoder waits for a pause before it changes the bandwidth, so each has its own.
    encoders = [Encoder(ONLY_SILK) for _ in SPEECH_BANDWIDTHS]
    for encoder, bandwidth in zip(encoders, SPEECH_BANDWIDTHS):
        encoder.set(SET_BANDWIDTH, bandwidth)
        encoder.set(SET_EXPECTED_LOSS, 20)
    packets, at = [], 0
    for step in range(steps):
        encoder = encoders[step // 2 % 3]
        encoder.set(SET_FORCE_CHANNELS, 1 if step % 5 == 3 else 2)
        encoder.set(SET_BITRATE, (24000, 12000, 40000)[step % 3])
        encoder.set(SET_REDUNDANCY, step // 2 % 2)
        for _ in range(2):
            length = (960, 480, 1920, 2880)[step % 4]
            packets.append(encoder.encode(sound(at, length, "speech")))
            at += length
    return packets


def mixed():
    """A few packets, with other settings for every second one."""
    encoder = Encoder()
    packets, at = [], 0
    for step in range(16):
        encoder.set(SET_BANDWIDTH, BANDWIDTHS[-1 - step // 4 % 4])
        encoder.set(SET_FORCE_CHANNELS, 1 if step % 5 == 3 else 2)
        encoder.set(SET_BITRATE, (32000, 64000, 128000, 256000)[step * 3 % 4])
        for _ in range(2):
            length = 120 << step % 4
            packets.append(encoder.encode(sound(at, length, "mixed")))
            at += length
    return packets


def random_packets(count, seed, kinds, loudest=math.inf):
    """Random bytes that are packets with these kinds of frames, except for those that would be louder."""
    noise = random.Random(seed)
    decoder = Decoder(2)
    packets = []
    while len(packets) < count:
        size = noise.choice((noise.randrange(2, 20), noise.randrange(2, 100), noise.randrange(2, 1275)))
        if loudest < math.inf:
            size = min(size, 200)
        kind = 8 * kinds[0] + 4 * noise.randrange(2 * len(kinds))
        if loudest == math.inf and size % 2 == 0 and size >= 4:
            # Two frames of the same size.
            kind |= noise.randrange(2)
        packet = bytes([kind]) + noise.randbytes(size)
        before = decoder.saved()
        samples, _ = decoder.decode(packet)
        if max(map(abs, samples)) <= loudest:
            packets.append(packet)
        else:
            decoder.restore(before)
    return packets


def changes(steps, pause=0, seed="changes"):
    """Packets that go from SILK to CELT and back, with other settings each time.

    Now and then a pause follows, which has this many packets. The encoder leaves some of them empty.
    """
    encoder = Encoder(ONLY_SILK)
    encoder.set(SET_PAUSES, 1)
    encoder.set(SET_EXPECTED_LOSS, 20)
    packets, at = [], 0
    for step in range(steps):
        length = (960, 480, 1920)[step // 2 % 3]
        if step % 2 == 0:
            encoder.set(SET_BANDWIDTH, 1103)
        encoder.set(SET_MODE, ONLY_CELT if step % 2 else ONLY_SILK)
        encoder.set(SET_FORCE_CHANNELS, 1 if step % 5 == 3 else 2)
        encoder.set(SET_BITRATE, (24000, 64000, 16000, 40000)[step % 4])
        for index in range(4 + (pause if step % 4 == 3 else 0)):
            if index == 1:
                # The first packet is still encoded with the last mode, which can't do all bandwidths.
                encoder.set(SET_BANDWIDTH, (1103, 1105, 1101, 1103, 1102, 1104)[step % 6])
            samples = sound(at, length, seed) if index < 4 else array("f", bytes(8 * length))
            packets.append(encoder.encode(samples))
            at += length
    return packets


def all_changes(steps, seed="all-changes"):
    """Packets that go from each of the three modes to both others, with other settings each time."""
    encoder = Encoder(ONLY_SILK)
    encoder.set(SET_EXPECTED_LOSS, 20)
    packets, at = [], 0
    for step in range(steps):
        mode = (ONLY_SILK, HYBRID, ONLY_CELT, HYBRID, ONLY_SILK, ONLY_CELT)[step % 6]
        length = (960, 480)[step // 3 % 2]
        encoder.set(SET_MODE, mode)
        encoder.set(SET_FORCE_CHANNELS, 1 if step % 5 == 3 else 2)
        encoder.set(SET_BITRATE, (32000, 64000, 24000, 48000)[step % 4])
        for index in range(4):
            if index == 1 or mode == HYBRID:
                bandwidths = {ONLY_SILK: SPEECH_BANDWIDTHS, HYBRID: HYBRID_BANDWIDTHS, ONLY_CELT: BANDWIDTHS}[mode]
                encoder.set(SET_BANDWIDTH, bandwidths[step // 6 % len(bandwidths)])
            packets.append(encoder.encode(sound(at, length, seed)))
            at += length
    return packets


def empty(packet):
    """One as long as this whose frames are all empty. There are three ways to write it."""
    count = 1 if packet[0] % 4 == 0 else 2
    start = packet[0] & 0xFC
    if count == 1:
        return bytes([start]) if packet[-1] % 2 else bytes([start, packet[-1]])
    return bytes([start | 1]) if packet[-1] % 2 else bytes([start | 3, 2])


def with_gaps(packets, seed):
    """The same packets, but one in five is empty, and so are ten in a row now and then."""
    noise = random.Random(seed)
    result, gap = [], 0
    for packet in packets:
        gap = gap - 1 if gap else noise.choice((0,) * 16 + (1, 1, 2, 10))
        result.append(empty(packet) if gap else packet)
    return result


def with_noise(packets, length):
    """The same packets, but after a long gap every second one is empty. For those, CELT has only noise."""
    gap = range(1, LONG_GAP // length)
    return [empty(packet) if index in gap or index % 2 else packet for index, packet in enumerate(packets)]


def gaps():
    """A few packets that go from SILK to CELT and back, some of them empty."""
    # In this order: in SILK, at the start of CELT, twice in SILK, in CELT, at the start of SILK, at the end of SILK,
    # from CELT to SILK for 100 ms, and in CELT for so long that it only has noise, also after the next frame.
    missing = (2, 5, 10, 11, 14, 16, 20, 22, 23, 24, *range(34, 40), 41)
    # With this noise, the last digits matter less than with most others.
    packets = changes(8, seed=358)
    # A frame without any sound tells the decoder that there is none in the background.
    packets += [SILENCE] + [packets[-1]] * 9
    packets = [empty(packet) if index in missing else packet for index, packet in enumerate(packets)]
    return [*packets, WEAK_PITCH, empty(WEAK_PITCH)]


def random_speech():
    """The random packets of SILK for the clip."""
    rare = [STARTS_WITH_CELT, TOO_LARGE, LONGEST_PITCH, FAR_WEIGHTS]
    return [*rare, *random_packets(12, "clip", SPEECH_KINDS, 1.0)]


def hybrid():
    """A few packets that go from each mode to both others, some of them empty."""
    # In this order: in hybrid mode, at its end, at the start of hybrid mode after CELT, twice in it, at the
    # start of SILK, and at the start of hybrid mode after SILK.
    missing = (6, 8, 12, 14, 15, 16, 28)
    # Frames of 2.5 ms are shorter than the change to them, and their encoder does not know of one. The noise is chosen
    # as in `gaps`.
    packets = all_changes(8, seed=302) + mixed()[:2]
    return [empty(packet) if index in missing else packet for index, packet in enumerate(packets)]


def random_hybrid():
    """The random packets of hybrid mode for the clip."""
    packets = random_packets(12, "clip", HYBRID_KINDS, 1.0)
    music = random_packets(1, "clip", KINDS, 1.0)
    start = [HYBRID_STARTS_WITH_CELT, EXACT_CELT, TOO_LARGE_CELT]
    # The first packet after a change to CELT is missing once.
    end = [HYBRID_ENDS_WITH_CELT, b"\xfc", *music, HYBRID_ENDS_WITH_CELT, STARTS_WITH_CELT]
    return [*start, *packets, *end]


def many(count, kinds, has_gaps=False):
    """The random packets of the crate's own tests."""
    state = 1

    def below(end):
        nonlocal state
        state = (state * 1664525 + 1013904223) % 2**32
        return (state >> 16) % end

    packets = []
    for _ in range(count):
        kind = below(2 * len(kinds))
        first = 8 * kinds[kind // 2] + 4 * (kind % 2) + below(2)
        size = 0 if has_gaps and below(4) == 0 else 4 + 2 * below((9, 50, 636)[below(3)])
        packets.append(bytes([first, *(below(256) for _ in range(size))]))
    return packets


def many_changes(count):
    """The same with all kinds, and with empty ones."""
    return many(count, range(32), has_gaps=True)


def surround(channels, length, bitrate, count, gap=()):
    """Packets with this many channels, each of which has another tone and noise. The streams of some are empty."""
    encoder = SurroundEncoder(channels, bitrate)
    packets = []
    for index in range(count):
        parts = [sound(index * length, length, f"channel{channel}")[::2] for channel in range(channels)]
        # They differ in when they are loud.
        loud = [0.2 + 0.8 * abs(math.sin(index / 9 + channel)) for channel in range(channels)]
        samples = array("f", (loud[c] * parts[c][at] for at in range(length) for c in range(channels)))
        packet = encoder.encode(samples)
        packets.append(without_frames(packet, encoder.layout.streams) if index in gap else packet)
    return encoder.layout, packets


def without_frames(packet, streams):
    """The same with only the first byte of the packet of every stream. Each has one frame."""
    result = b""
    for left in range(streams - 1, 0, -1):
        size, at = packet[1], 2
        if size >= 252:
            size, at = size + 4 * packet[2], 3
        result += bytes([packet[0], 0])
        packet = packet[at + size :]
    return result + packet[:1]


def size_of(frame):
    """How the size of a frame is written (RFC 6716 section 3.2.1)."""
    size = len(frame)
    return bytes([size]) if size < 252 else bytes([252 + size % 4, (size - 252) // 4])


def written(start, frames, noise, is_last):
    """A packet with these frames, in one of the ways there are. All but the last have one more size (appendix B)."""
    is_same = len(set(map(len, frames))) == 1
    sizes = b"".join(map(size_of, frames[:-1]))
    last_size = b"" if is_last else size_of(frames[-1])
    # In the order of the last two bits.
    ways = [len(frames) == 1, len(frames) == 2 and is_same, len(frames) == 2, True]
    code = noise.choice([code for code, is_possible in enumerate(ways) if is_possible])
    count, padding = b"", b""
    if code == 3:
        has_sizes = not is_same or noise.randrange(2)
        flags = 0x80 if has_sizes else 0
        if noise.randrange(2):
            flags |= 0x40
            size = noise.choice((0, 5, 254, 300))
            padding = noise.randbytes(size)
            count = bytes([255] * (size // 254) + [size % 254])
        count = bytes([flags | len(frames)]) + count
        sizes = sizes if has_sizes else b""
    elif code != 2:
        sizes = b""
    return bytes([start | code]) + count + sizes + last_size + b"".join(frames) + padding


def random_streams(count, seed):
    """Random packets for random streams."""
    noise = random.Random(f"streams{seed}")
    streams = noise.randrange(2, 7)
    pairs = noise.randrange(streams + 1)
    decoded = streams + pairs
    sources = [noise.choice((*range(decoded), 255)) for _ in range(noise.randrange(1, 9))]
    # The kinds of frames that last 10 ms and 20 ms.
    lengths = {
        480: (0, 4, 8, 12, 14, 18, 22, 26, 30),
        960: (1, 5, 9, 13, 15, 19, 23, 27, 31),
    }
    packets = []
    for _ in range(count):
        # All of them last 20 ms or 40 ms.
        total = noise.choice((960, 1920))
        packet = b""
        for stream in range(streams):
            length = noise.choice(tuple(lengths))
            start = 8 * noise.choice(lengths[length]) + 4 * noise.randrange(2)
            sizes = [noise.choice((0, 2, 10, 80, 260, 1275)) for _ in range(total // length)]
            if noise.randrange(2):
                sizes = sizes[:1] * len(sizes)
            frames = [noise.randbytes(noise.randrange(size + 1) if noise.randrange(2) else size) for size in sizes]
            packet += written(start, frames, noise, stream == streams - 1)
        packets.append(packet)
    return Layout(255, streams, pairs, sources), packets


def damaged(packets, seed):
    """The same packets, of which some have wrong bits or are cut short. If they have one frame, they still do."""
    noise = random.Random(seed)
    result = []
    for packet in packets:
        packet = bytearray(packet)
        if len(packet) > 3 and packet[0] % 4 == 0:
            for _ in range(noise.randrange(3)):
                packet[noise.randrange(1, len(packet))] ^= 1 << noise.randrange(8)
            if noise.randrange(4) == 0:
                del packet[noise.randrange(3, len(packet)) :]
        result.append(bytes(packet))
    return result


def kinds():
    """The name of each file, and how to make its packets."""
    yield "mixed", mixed, ()
    yield "random", random_packets, (24, "clip", KINDS, 1.0)
    yield "many", many, (3000, KINDS)
    yield "speech", speech, ()
    yield "long-speech", speech, (200,)
    yield "random-speech", random_speech, ()
    yield "many-speech", many, (1000, SPEECH_KINDS)
    yield "gaps", gaps, ()
    yield "many-changes", many_changes, (1000,)
    yield "long-changes", changes, (300, 30)
    yield "hybrid", hybrid, ()
    yield "random-hybrid", random_hybrid, ()
    yield "many-hybrid", many, (1000, HYBRID_KINDS)
    yield "long-all-changes", all_changes, (300,)
    yield "surround", surround, (6, 480, 256000, 10)
    for channels in range(3, 9):
        for length in (120, 480, 960):
            for bitrate in (12000, 32000, 80000):
                settings = (channels, length, bitrate * channels, RATE // length)
                yield "surround-" + "-".join(map(str, settings)), surround, settings
                yield "surround-" + "-".join(map(str, settings)) + "-gaps", surround, (*settings, range(5, 400, 7))
    for number in range(64):
        yield f"streams{number}", random_streams, (200, number)
    for number in range(16):
        yield f"random{number}", random_packets, (1500, number, KINDS)
        yield f"random-speech{number}", random_packets, (500, number, SPEECH_KINDS)
        yield f"random-hybrid{number}", random_packets, (500, number, HYBRID_KINDS)
    for length in (120, 240, 480, 960):
        for bandwidth in BANDWIDTHS:
            for channels in (1, 2):
                for bitrate in (16000, 48000, 96000, 256000, 510000):
                    settings = (length, bandwidth, channels, bitrate, 1)
                    yield "-".join(map(str, settings)), encoded, settings
    for length in (480, 960, 1920, 2880):
        for bandwidth in SPEECH_BANDWIDTHS:
            for channels in (1, 2):
                for bitrate, loss in ((8000, 0), (16000, 0), (24000, 20), (40000, 0)):
                    settings = (length, bandwidth, channels, bitrate, loss, 1)
                    yield "speech-" + "-".join(map(str, settings)), encoded_speech, settings
    for length in (480, 960):
        for bandwidth in HYBRID_BANDWIDTHS:
            for channels in (1, 2):
                for bitrate, loss in ((16000, 0), (32000, 20), (64000, 0), (128000, 0)):
                    settings = (length, bandwidth, channels, bitrate, loss, 1)
                    yield "hybrid-" + "-".join(map(str, settings)), encoded_speech, settings


def make(folder, name, kind, settings):
    """Writes the packets to files, and once more with damage."""
    packets = kind(*settings)
    paths = []
    layout = None
    if kind in (surround, random_streams):
        layout, packets = packets
        (folder / f"{name}.head").write_bytes(layout.head())
    versions = {name: packets}
    if name not in CLIPS and not layout:
        versions[f"{name}-gaps"] = with_gaps(packets, name)
        if kind in (encoded, encoded_speech, speech, changes, all_changes):
            versions[f"{name}-damaged"] = damaged(packets, name)
        if kind is encoded:
            versions[f"{name}-noise"] = with_noise(packets, settings[0])
    for name, packets in versions.items():
        path = folder / f"{name}.bit"
        decoder = SurroundDecoder(layout) if layout else Decoder(2)
        with path.open("wb") as file:
            for packet in packets:
                _, final = decoder.decode(packet)
                file.write(struct.pack(">II", len(packet), final) + packet)
        paths.append(path)
    return paths


def layout_of(path):
    """That of a file with several streams."""
    head = path.with_suffix(".head")
    if head.exists():
        family, streams, pairs, *sources = head.read_bytes()[18:]
        return Layout(family, streams, pairs, sources)


def packets_of(path):
    data = path.read_bytes()
    at = 0
    while at < len(data):
        (size,) = struct.unpack_from(">I", data, at)
        yield data[at + 8 : at + 8 + size]
        at += 8 + size


class Result:
    """How the crate decodes a file."""

    def __init__(self, path, output):
        self.name = f"{path.name} to {output}"
        self.problem = None
        # Of the packets that may be off, how many there are, and how many are by more than a 100th of the loudest.
        self.loose = self.far = 0


def compare(program, path, output):
    """Compares the samples of the crate with those of libopus."""
    result = Result(path, output)
    ours = subprocess.run([program, path, output], capture_output=True)
    if ours.returncode:
        result.problem = ours.stderr.decode().strip()
        return result
    decoder = {"mono": Decoder(1), "stereo": Decoder(2)}.get(output) or SurroundDecoder(layout_of(path))
    channels = decoder.channels
    theirs = [decoder.decode(packet)[0] for packet in packets_of(path)]
    samples = array("f", ours.stdout)
    if len(samples) != sum(map(len, theirs)):
        result.problem = f"{len(samples)} samples are not the {sum(map(len, theirs))} of libopus"
        return result
    # Whether CELT may repeat what it had. Random packets of SILK can end with a frame of it.
    has_repeats = path.stem in ("gaps", "hybrid", "many-changes", "long-changes-damaged", "long-all-changes-damaged")
    has_repeats |= path.stem.startswith("streams")
    has_repeats |= path.stem.endswith("-gaps") and not path.stem.startswith(("speech", "long-speech", "hybrid-"))
    start = LONG_GAP * channels if path.stem.endswith("-noise") else 0
    at, loudest = 0, 1e-3
    for number, packet in enumerate(theirs):
        # Random packets can be a million times louder than any sound, and are heard for a while.
        loudest = max(loudest * 0.9, max(map(abs, packet)))
        distances = [abs(one - other) for one, other in zip(packet, samples[at : at + len(packet)])]
        at += len(packet)
        if not all(map(math.isfinite, distances)):
            result.problem = f"packet {number} has something that is no number"
            return result
        # What SILK makes has 16 bits.
        is_speech = max(map(abs, packet)) <= 1 and all((32768 * sample).is_integer() for sample in packet)
        if (has_repeats or at <= start) and not is_speech:
            result.loose += 1
            result.far += max(distances) > loudest / 100
        elif max(distances) > (0 if is_speech else loudest / 20_000):
            result.problem = f"packet {number} is off by {max(distances):.2g}, where the loudest is {loudest:.2g}"
            return result
    return result


def build():
    """The program that decodes with the crate."""
    command = ["cargo", "build", "--quiet", "--release", "--manifest-path", ROOT / "Cargo.toml"]
    command += ["--target-dir", ROOT / "target", "-p", "media-opus", "--example", "opus_to_pcm"]
    subprocess.run(command, check=True)
    return ROOT / "target/release/examples/opus_to_pcm"


def check(job):
    return compare(*job)


def main():
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    program = build()
    with ProcessPoolExecutor(16) as pool:
        made = [pool.submit(make, folder, *kind) for kind in kinds()]
        files = [path for paths in made for path in paths.result()]
        files += map(Path, sys.argv[2:])
        jobs = []
        for path in files:
            outputs = [path.with_suffix(".head")] if layout_of(path) else ["mono", "stereo"]
            jobs += [(program, path, output) for output in outputs]
        results = list(pool.map(check, jobs))
    problems = [result for result in results if result.problem]
    for result in problems:
        print(f"{result.name}: {result.problem}")
    print(f"{len(results) - len(problems)} of {len(results)} are right")
    loose, far = (sum(getattr(result, name) for result in results) for name in ("loose", "far"))
    print(f"where CELT may repeat what it had, {far} of {loose} packets are off by more than a 100th")

    # What the clips decode to, for the crate's tests.
    for name in CLIPS:
        layout = layout_of(folder / f"{name}.bit")
        decoder = SurroundDecoder(layout) if layout else Decoder(2)
        with (folder / f"{name}.pcm").open("wb") as file:
            for packet in packets_of(folder / f"{name}.bit"):
                samples, _ = decoder.decode(packet)
                limited = (max(-32768, min(32767, round(sample * 32768))) for sample in samples)
                file.write(struct.pack(f"<{len(samples)}h", *limited))
    sys.exit(bool(problems) or far > loose / 100)


if __name__ == "__main__":
    main()
