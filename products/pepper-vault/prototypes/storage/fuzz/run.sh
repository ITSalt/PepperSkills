#!/usr/bin/env bash
# Run every target with fixed seeds. Usage: run.sh BINARIES SEEDS OUTPUT SECONDS
# Each process has its own corpus and starts only from the repository seeds, so
# process N of a target repeats the same input sequence. After a crash it goes
# on with the next seed until its time is used up. Exit code 1 reports crashes.
set -euo pipefail
binaries=$1 seeds=$2 output=$3 seconds=$4
export ASAN_OPTIONS=quarantine_size_mb=64

campaign() {
    local target=$1 seed=$2 work=$output/$1-$2 end=$((SECONDS + seconds)) crashes=0
    mkdir -p "$work/corpus" "$work/artifacts"
    while ((end > SECONDS)); do
        FUZZ_STATS=$work/outcomes-$crashes "$binaries/$target" -seed=$((seed + crashes * 1000)) \
            -reload=0 -max_total_time=$((end - SECONDS)) -timeout=10 -rss_limit_mb=2048 \
            -max_len=16384 -dict="$seeds/dictionary" -artifact_prefix="$work/artifacts/" \
            -print_final_stats=1 "$work/corpus" "$seeds/$target" >"$work/log-$crashes" 2>&1 && break
        crashes=$((crashes + 1))
    done
    return $((crashes > 0))
}

pids=()
for target in outer inner xml; do
    for seed in 801 802 803; do
        campaign "$target" "$seed" &
        pids+=($!)
    done
done
status=0
for pid in "${pids[@]}"; do wait "$pid" || status=1; done
exit "$status"
