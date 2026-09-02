# Idle regression evidence — 2026-09-02

## Проверяемое утверждение

После стартовых работ release-сервер в простое не создаёт дополнительные Kafka producer-клиенты и укладывается в бюджет не более 2% одного логического CPU за 30 секунд.

## Реальный стенд и методика

- Бинарник: `gpt-5.6-sol` ветки task 1.3, commit `68293b8c269c10481397230ee567c022c7238b44`.
- Инфраструктура: существующие Postgres и Redpanda dev-стенда; отдельный процесс слушал `127.0.0.1:18080`, инфраструктура и основной debug-сервер не останавливались.
- Исторический backfill отключён явно (`APP_INTELLIGENCE_BACKFILL_MODE=off`), чтобы граница измерения начиналась после startup, а не включала известную batch-нагрузку.
- Готовность подтверждена логами `Kafka publisher initialized` и `listening`; затем не выполнялись HTTP-запросы 30 секунд.
- CPU рассчитан по дельте `utime+stime` в `/proc/<pid>/stat`, RSS и число потоков — по `/proc/<pid>/status`.

## Результат после исправления

```json
{"status":"passed","pid":1601235,"elapsed_seconds":30.059,"cpu_ticks_before":14,"cpu_ticks_after":60,"cpu_percent_one_core":1.530,"rss_kb_before":62904,"rss_kb_after":74652,"rss_delta_kb":11748,"threads_before":57,"threads_after":81,"producer_polling_threads_before":0,"producer_polling_threads_after":0,"publisher_init_log_count":1,"publisher_client_count_from_log":1,"binary":"/tmp/task14-cargo-target/release/server","evidence_dir":"/tmp/task14-live.BC7QPT"}
```

Ключевые значения: CPU `1.530%` одного CPU за `30.059 s`, publisher clients `1`, RSS `62904 -> 74652 KB` (+11748 KB), один startup-log publisher. CPU-бюджет 2% пройден. RSS в этом коротком idle-окне не является release-soak и не заменяет задачу 3.5.

## Сравнение с исходным симптомом

В исходном профиле change зафиксированы 19 постоянных `producer polling` потоков и примерно 20–24% одного CPU. В новом прогоне измеренный процессный idle составил 1.530%, а лог подтвердил ровно один process-lifetime publisher.

## Ограничения

Это evidence конкретного dev-запуска, а не универсальная гарантия для всех профилей. 30-минутный RSS/CPU soak вынесен в задачу 3.5; диагностический demo-скрипт — в задачу 4.2.