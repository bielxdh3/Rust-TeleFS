# Upload part size simulation

Every file goes up in parts of 32 MiB, one Telegram message each. The simulation compares 8, 16, 32 and 64 MiB with no account and no network.

Code: `crates/telegram/tests/partsize_sim/`. The comparison takes minutes, so it runs only with `TELEFS_SIM` set, in the `partsize-sim` CI workflow (on every change to the simulation itself). The report goes to the job summary and to the `partsize-sim` artifact. The model's quick tests run in the ordinary `cargo test`.

## What is real and what is modelled

Real (the app's own code): the volume, the queue, the RAM buffer, the upload in 512 KiB blocks, the block window, the choice of connections, the reaction to a wait notice and the publication.

Modelled: the network and Telegram. The clock is virtual, and the same seed gives the same result.

## The numbers

| Number | Base value | Range tried | Source |
|---|---|---|---|
| Link upload speed | 23.5 MB/s | 1 to 110 MB/s | Observed: a 188 Mbit/s link |
| Connections / blocks in flight | up to 8 / 128 of 512 KiB | fixed | Code |
| Wait asked for while sending blocks | 7 s | 1 to 30 s | Observed on the real service: 1 to 11 s, about one episode every 8 minutes |
| Tolerated byte rate | 4 MB/s | 2, 12 MB/s, no limit | **Guess.** Limited real uploads averaged 2.3 to 2.8 MB/s |
| Allowance before the byte limit | 32 MiB | 8 to 256 MiB | **Guess** |
| Message limit | 1000 in a row, then 3/s, 600 s wait | 20 to 60 in a row, 0.1 to 1/s, 30 s to 30 min wait | Partly observed: about 1000 messages in 300 s went through; after about 2000 a wait of about 30 minutes followed. The shape of the limit is a **guess** |
| Delay per request | 200 ms | 30 ms to 2.5 s | **Guess.** Real blocks take 0.7 to 10 s, queueing included |
| Publishing a document | +300 ms | 0 to 5 s | **Guess** |
| Bandwidth per connection | (shared link) | 1 and 6 MB/s | **Guess** |
| Dropped connection | 1 every 256 MiB | never, 32 to 64 MiB | **Guess** |
| Lost part (sent again whole) | 1 every 512 MiB | never, 128 MiB | **Guess** |

Limits Telegram publishes (https://core.telegram.org/api/files, /api/config, /api/errors): a block of at most 512 KiB; 4000 blocks per file (8000 with Premium); `FLOOD_PREMIUM_WAIT_X` limits the upload speed of accounts without Premium. Telegram does not publish how many messages or requests per second an account may make.

## Not modelled

- Disk, CPU and encryption (real uploads show no waiting for the source).
- Download.
- Telegram's limits changing from one day to the next, and an account being blocked from sending.
- Other uploads of the same account at the same time.
- Direct upload: "4 parts" is the RAM buffer with room for 4 parts.
