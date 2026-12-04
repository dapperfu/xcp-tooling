/* xcp_arduino.cpp - Arduino wrapper: XCP.begin(Serial); XCP.loop(); XCP.event(); */
#if defined(ARDUINO)
#include "xcp.h"

#ifndef XCP_SERIAL_IDLE_MS
#  define XCP_SERIAL_IDLE_MS 100
#endif

XcpClass XCP;

static int arduino_send(void *ctx, uint8_t *pkt, uint16_t len)
{
    return static_cast<XcpClass *>(ctx)->_send(pkt, len);
}

#if XCP_ENABLE_TIMESTAMP
extern "C" uint32_t xcp_port_timestamp(void)
{
    return (uint32_t)micros();
}
#endif

void XcpClass::begin(Stream &stream)
{
    _stream = &stream;
    _udp = nullptr;
    _ctr = 0;
    xcp_deframer_reset(&_rx);
    xcp_init(arduino_send, this);
}

void XcpClass::begin(UDP &udp, uint16_t port)
{
    _udp = &udp;
    _stream = nullptr;
    _ctr = 0;
    _peerPort = 0;
    udp.begin(port);
    xcp_init(arduino_send, this);
}

int XcpClass::_send(uint8_t *pkt, uint16_t len)
{
    uint8_t *f = xcp_frame(pkt, len, &_ctr);
    size_t n = (size_t)len + XCP_TL_HEADROOM;
    if (_stream)
        return _stream->write(f, n) == n ? 0 : -1;
    if (_udp && _peerPort) {
        if (!_udp->beginPacket(_peer, _peerPort))
            return -1;
        _udp->write(f, n);
        return _udp->endPacket() ? 0 : -1;
    }
    return -1;
}

void XcpClass::loop()
{
    if (_stream) {
        int avail = _stream->available();
        if (avail > 0) {
            _lastRx = millis();
            while (avail-- > 0) {
                uint8_t b = (uint8_t)_stream->read();
                xcp_deframer_feed(&_rx, &b, 1);
            }
        } else if (xcp_deframer_busy(&_rx) && millis() - _lastRx > XCP_SERIAL_IDLE_MS) {
            xcp_deframer_reset(&_rx);   /* resynchronise after a broken frame */
        }
    } else if (_udp) {
        int size;
        while ((size = _udp->parsePacket()) > 0) {
            uint8_t buf[XCP_MAX_CTO + XCP_TL_HEADROOM];
            int n = _udp->read(buf, sizeof buf);
            int off = 0;
            while (n - off >= XCP_TL_HEADROOM) {
                uint16_t len = (uint16_t)(buf[off] | ((uint16_t)buf[off + 1] << 8));
                const uint8_t *pkt = buf + off + XCP_TL_HEADROOM;
                if (len == 0 || len > XCP_MAX_CTO || off + XCP_TL_HEADROOM + (int)len > n)
                    break;
                /* The first CONNECT, or a CONNECT while idle, selects the master. */
                if (pkt[0] == 0xFF || !_peerPort) {
                    _peer = _udp->remoteIP();
                    _peerPort = _udp->remotePort();
                }
                xcp_command(pkt, len);
                off += XCP_TL_HEADROOM + (int)len;
            }
        }
    }
}
#endif /* ARDUINO */
