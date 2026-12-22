# Design Study Evidence

## Description

Results of the experiments of the original design study, with their conditions and limits. They inform decisions and guarantee nothing.

## Level

measured evidence

## Independent Recovery

```
setup: A 90495774-byte synthetic MP4 split into two 32 MiB pieces and a 23386910-byte tail, each encrypted to a fresh per-version recipient, with a JSON manifest encrypted for two recipients. The ordinary identity was discarded and the version identity recovered from the offline recipient's manifest.
goAgeToRustRage: Exact match, 27025 extra data bytes, Go age 1.4.0 writing and rage 0.13.0 reading.
rustRageToGoAge: Exact match, 27285 extra data bytes, rage 0.13.0 writing and Go age 1.4.0 reading.
rejections: Both rejected a wrong identity, a changed byte and a one-byte truncation; a whole-file SHA-256 check detected reversed segments.
limits: A command-line check with disposable keys. No signed catalogs, freshness, power loss, cloud performance, browser interoperability, enrolment, revocation or production security were tested.
```

## Video Seeking

```
setup: FFmpeg 7.1.6, 60 seconds of 1280 by 720 synthetic H.264 at 30 fps, 12 Mbit/s requested, 60-frame GOP. One frame decoded at 0, 15.3, 30.3, 45.3 and 58.3 seconds per new process, counted by FFmpeg's byte and seek counters.
original: 90495774 bytes, median 1134148 bytes read, median 3 seeks.
fastStart: 90495774 bytes, median 1101428 bytes read, median 1 seek.
proxy360p: 9031248 bytes, median 196608 bytes read, median 1 seek.
limits: Local logical reads only. Real S3 bytes depend on encryption windows, coalescing, codecs, caching and GOP length. The 82.7 percent reduction is not a speed promise; phone HEVC, long-GOP, variable frame rate, HDR and large masters remain to test.
```
