# xcp-client session files

`xcp-client --config <file.toml>` runs a session; add `--headless` (or
`headless = true` in the file) to run it without a window. Every key is
optional; paths are relative to the TOML file.

| Key | Default | Meaning |
|---|---|---|
| `headless` | `false` | No window: print the log, exit when `[stop]` fires. Needs `connect = true`. |
| `[connection] transport` | Simulator | `simulator`, `tcp`, `serial`, `socketcan` |
| `[connection] target` | per transport | `host:port`, `/dev/ttyUSB0`, `can0` |
| `[connection] a2l` | built-in demo | A2L, MAP or SYM file |
| `[connection] connect` | `false` | Connect at startup |
| `[measure] signals` | `["*"]` | Measurement names to sample; `"*"` = all |
| `[measure] calibrations` | `false` | Also sample every characteristic via DAQ |
| `[measure] start` | `false` | Start DAQ once connected |
| `[record] file` | — | Present ⇒ record to MDF 4; `{date}` `{time}` `{datetime}` substituted |
| `[[write]] name`, `value` | — | Calibration writes, sent after connecting |
| `[stop] after_s` | — | Stop DAQ and close the file after N s; headless then exits |

Exit codes (headless): `0` done, `1` could not connect, `2` bad config.

Examples: [record-60s.toml](record-60s.toml),
[open-and-connect.toml](open-and-connect.toml),
[simulator-headless.toml](simulator-headless.toml).

## Signals (headless)

| Signal | Effect |
|---|---|
| `SIGINT` (Ctrl-C), `SIGTERM` | Stop DAQ, finish the MDF file, disconnect, exit 0 — same as `[stop] after_s` |
| `SIGHUP` | Close the current MDF, restart DAQ, record into a new file |

For `SIGHUP` rotation, put `{time}` or `{datetime}` in `[record] file`, or the
new file overwrites the old one. Both are to the second, so don't send two
`SIGHUP`s in the same second.

```bash
kill -HUP $(pidof xcp-client)   # start a new MDF file
```
