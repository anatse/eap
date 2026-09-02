# Ресурсные профили idle-server-resource-efficiency

Этот документ задаёт измеримые профили стенда. Значения передаются через
`APP_*`; production deployment должен задавать их конфигурацией, а не менять
код.

## Dev

- `APP_TOKIO_WORKER_THREADS=16`
- `APP_INDEX_BACKFILL_CONCURRENCY=1`
- `APP_EMBEDDING_INTRA_THREADS=4`
- `APP_EMBEDDING_BATCH_SIZE=1`
- `APP_INTELLIGENCE_BACKFILL_MODE=missing`
- soak: `SOAK_SECONDS=1800`, `SAMPLE_INTERVAL_SECONDS=5`
- budget: RSS final growth `<=262144 KiB`, average idle CPU `<=2%`, thread growth `<=2`

## Pilot baseline

Start from the Dev values, then size worker count and embedding threads from the
node's CPU and memory limit. Keep backfill concurrency at one until a measured
soak proves a larger value safe. Run the release soak after warm-up and retain
`warmup-final.json`, `soak.csv`, and `result.json` as evidence.

## Resource topology

One process owns one shared Kafka publisher; outbox relay uses configured
minimum/maximum idle intervals and delivery latency; semantic projections store
source SHA/blob, model and schema coverage. The soak must report RSS, CPU,
and thread count for the same PID and must not restart it.