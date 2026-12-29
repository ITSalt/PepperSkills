# Check a synchronized folder on a real device

Hosted CI has no synchronization client, so eviction and the behavior inside a
synchronized folder need this check on macOS and Windows. Use synthetic files
only. Repeat it per provider and mode, for example Google Drive in streaming
and mirroring mode.

Build once in `products/pepper-vault/prototypes/storage`:

```
cargo build --locked -p pepper-vault-durable
```

The command is `target/debug/pepper-vault-durable`, with `.exe` on Windows.
`FOLDER` is the synchronized folder. `PRIVATE` is a new directory outside of
every synchronized folder.

1. Run `pepper-vault-durable trial FOLDER/pv-trial.bin PRIVATE`. Expect
   `PASS 20 replacements`. The command refuses an existing file. Record any
   other output. An error at round 1 means that the folder has no safe
   exchange.
2. Wait until the client reports completion. Expect one `pv-trial.bin`, no
   names starting with `.pv-` and no conflict copies, here and in the web
   interface of the provider.
3. Run `pepper-vault-durable inspect FOLDER/pv-trial.bin`. Expect
   `evicted=false`. Record the whole line.
4. Evict the file: "Remove Download" in Finder, "Free up space" in Explorer
   or the matching command of the provider. Disconnect the network.
5. Run `inspect` again. Expect `evicted=true` and record the line. Expect the
   file to stay evicted. If the line says `evicted=false`, this provider does
   not use the known marks: record the flags and treat the folder as
   unsupported.
6. Reconnect, open the file in another program to download it and run
   `inspect` once more. Expect `evicted=false`.
7. Record the versions of the system and the client, then delete
   `pv-trial.bin` and `PRIVATE`.

`inspect` reads only the directory entry and never opens the file. Do not use
other tools between steps 4 and 5, because a preview may start the download.
