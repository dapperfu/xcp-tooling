#!/usr/bin/env python3
"""Host test: starts build/xcp_demo on a private port and exercises
CONNECT, UPLOAD/DOWNLOAD and a DAQ run over TCP and UDP.

XCP_DEMO names another demo ECU with the same variables, for example the
Rust one (server-reference/rust); its addresses then come from nm instead of the
linker map."""
import os, re, socket, struct, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
DEMO = os.environ.get("XCP_DEMO") or os.path.join(HERE, "..", "build", "xcp_demo")
MAP = None if os.environ.get("XCP_DEMO") else os.path.join(HERE, "..", "build", "xcp_demo.map")
PORT = 15555


def map_addr(name):
    if MAP is None:
        txt = subprocess.run(["nm", DEMO], check=True, capture_output=True, text=True).stdout
        m = re.search(r"^([0-9a-f]+) \S %s$" % re.escape(name), txt, re.M)
    else:
        txt = open(MAP).read()
        m = re.search(r"^\s+(0x[0-9a-f]+)\s+%s$" % re.escape(name), txt, re.M)
    assert m, name
    return int(m.group(1), 16)


class Tcp:
    def __init__(self):
        self.s = socket.create_connection(("127.0.0.1", PORT), timeout=2)
        self.buf = b""

    def send(self, frame):
        self.s.sendall(frame)

    def recv_frame(self):
        while True:
            if len(self.buf) >= 4:
                n, ctr = struct.unpack_from("<HH", self.buf)
                if len(self.buf) >= 4 + n:
                    pkt = self.buf[4:4 + n]
                    self.buf = self.buf[4 + n:]
                    return ctr, pkt
            d = self.s.recv(4096)
            assert d, "connection closed"
            self.buf += d


class Udp:
    def __init__(self):
        self.s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.s.settimeout(2)
        self.s.connect(("127.0.0.1", PORT))
        self.q = []

    def send(self, frame):
        self.s.send(frame)

    def recv_frame(self):
        while not self.q:
            d = self.s.recv(65536)
            while d:
                n, ctr = struct.unpack_from("<HH", d)
                self.q.append((ctr, d[4:4 + n]))
                d = d[4 + n:]
        return self.q.pop(0)


class Master:
    def __init__(self, link):
        self.l = link
        self.ctr = 0
        self.daq = []

    def cmd(self, pkt, expect_err=None):
        self.l.send(struct.pack("<HH", len(pkt), self.ctr) + pkt)
        self.ctr += 1
        while True:
            _, r = self.l.recv_frame()
            if r[0] >= 0xFC:
                break
            self.daq.append(r)
        if expect_err is not None:
            assert r[0] == 0xFE and r[1] == expect_err, r.hex()
        else:
            assert r[0] == 0xFF, "cmd %s -> %s" % (pkt.hex(), r.hex())
        return r

    def upload(self, addr, n):
        return self.cmd(struct.pack("<BBBBI", 0xF4, n, 0, 0, addr))[1:]

    def download(self, addr, data):
        self.cmd(struct.pack("<BBBBI", 0xF6, 0, 0, 0, addr))
        self.cmd(bytes([0xF0, len(data)]) + data)


def run(link_cls, name):
    a_cnt, a_sine = map_addr("demo_counter"), map_addr("demo_sine")
    a_gain, a_en = map_addr("demo_gain"), map_addr("demo_enable")
    m = Master(link_cls())

    r = m.cmd(bytes([0xFF, 0]))
    assert r[1] & 0x05 == 0x05 and r[2] & 1 == 0
    max_cto, max_dto = r[3], struct.unpack_from("<H", r, 4)[0]
    assert (max_cto, max_dto) == (248, 1400)
    assert m.cmd(bytes([0xFD]))[1] == 0
    m.cmd(bytes([0xFC]), expect_err=0x00)
    m.cmd(bytes([0xC0]), expect_err=0x20)

    r = m.cmd(bytes([0xFA, 0]))
    n = struct.unpack_from("<I", r, 4)[0]
    assert m.cmd(bytes([0xF5, n]))[1:] == b"xcp_demo"

    # calibration round trip
    assert struct.unpack("<f", m.upload(a_gain, 4))[0] == 1.0
    m.download(a_gain, struct.pack("<f", 2.5))
    assert struct.unpack("<f", m.upload(a_gain, 4))[0] == 2.5
    m.cmd(struct.pack("<BBBBIB", 0xED, 1, 0, 0, a_en, 1))  # SHORT_DOWNLOAD
    assert m.upload(a_en, 1) == b"\x01"
    # checksum (ADD_11) over demo_gain
    m.cmd(struct.pack("<BBBBI", 0xF6, 0, 0, 0, a_gain))
    r = m.cmd(struct.pack("<BBBBI", 0xF3, 0, 0, 0, 4))
    assert r[1] == 1 and struct.unpack_from("<I", r, 4)[0] == sum(struct.pack("<f", 2.5)) & 0xFF
    # out-of-image access is refused, not a crash
    m.cmd(struct.pack("<BBBBI", 0xF4, 4, 0, 0, 0x10), expect_err=0x24)
    m.cmd(struct.pack("<BBBBIB", 0xED, 1, 0, 0, 0x10, 1), expect_err=0x23)

    # DAQ info
    r = m.cmd(bytes([0xDA]))
    assert r[1] & 0x11 == 0x11 and struct.unpack_from("<H", r, 4)[0] == 2
    r = m.cmd(bytes([0xD9]))
    assert r[5] == 0x34 and struct.unpack_from("<H", r, 6)[0] == 1
    r = m.cmd(struct.pack("<BBH", 0xD7, 0, 1))
    assert r[4] == 100 and m.cmd(bytes([0xF5, r[3]]))[1:] == b"100ms"

    # DAQ: list 0 @10ms {counter, sine} with timestamp; list 1 @100ms {counter}
    m.cmd(bytes([0xD6]))
    m.cmd(struct.pack("<BBH", 0xD5, 0, 2))
    m.cmd(struct.pack("<BBHB", 0xD4, 0, 0, 1))
    m.cmd(struct.pack("<BBHB", 0xD4, 0, 1, 1))
    m.cmd(struct.pack("<BBHBB", 0xD3, 0, 0, 0, 2))
    m.cmd(struct.pack("<BBHBB", 0xD3, 0, 1, 0, 1))
    m.cmd(struct.pack("<BBHBB", 0xE2, 0, 0, 0, 0))
    m.cmd(struct.pack("<BBBBI", 0xE1, 0xFF, 4, 0, a_cnt))
    m.cmd(struct.pack("<BBBBI", 0xE1, 0xFF, 4, 0, a_sine))
    m.cmd(struct.pack("<BBBBI", 0xE1, 0xFF, 4, 0, a_sine), expect_err=0x29)
    m.cmd(struct.pack("<BBHBB", 0xE2, 0, 1, 0, 0))
    m.cmd(struct.pack("<BBBBI", 0xE1, 0xFF, 4, 0, a_cnt))
    m.cmd(struct.pack("<BBHHBB", 0xE0, 0x10, 0, 0, 1, 0))
    m.cmd(struct.pack("<BBHHBB", 0xE0, 0x00, 1, 1, 1, 0))
    pid0 = m.cmd(struct.pack("<BBH", 0xDE, 2, 0))[1]
    pid1 = m.cmd(struct.pack("<BBH", 0xDE, 2, 1))[1]
    assert (pid0, pid1) == (0, 1)
    m.cmd(bytes([0xDD, 1]))
    t0 = time.time()
    while time.time() - t0 < 1.0:
        _, p = m.l.recv_frame()
        m.daq.append(p)
    assert m.cmd(bytes([0xFD]))[1] & 0x40
    m.cmd(bytes([0xDD, 0]))
    assert m.cmd(bytes([0xFD]))[1] == 0

    fast = [struct.unpack("<IIf", p[1:]) for p in m.daq if p[0] == 0]
    slow = [struct.unpack("<I", p[1:])[0] for p in m.daq if p[0] == 1]
    assert 80 <= len(fast) <= 120, len(fast)
    assert 8 <= len(slow) <= 12, len(slow)
    cnts = [c for _, c, _ in fast]
    assert all(b - a == 1 for a, b in zip(cnts, cnts[1:])), "lost samples"
    dts = [b[0] - a[0] for a, b in zip(fast, fast[1:])]
    assert 9000 < sum(dts) / len(dts) < 11000, "timestamp not in microseconds"
    assert 2.0 < max(abs(s) for _, _, s in fast) <= 2.5 + 1e-6, "gain 2.5 not applied"

    m.download(a_gain, struct.pack("<f", 1.0))
    m.cmd(bytes([0xFE]))
    print("%s: OK  (%d fast + %d slow DAQ packets, mean dt %.0f us)"
          % (name, len(fast), len(slow), sum(dts) / len(dts)))


def main():
    p = subprocess.Popen([DEMO, str(PORT)], stdout=subprocess.DEVNULL)
    try:
        time.sleep(0.3)
        run(Tcp, "TCP")
        run(Udp, "UDP")
        assert p.poll() is None, "demo died"
    finally:
        p.kill()
    print("ALL PASSED")


if __name__ == "__main__":
    sys.exit(main())
