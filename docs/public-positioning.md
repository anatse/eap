# Публичное позиционирование EAP

Первый пакет принят владельцем и влит в PR #6 (54582d4). Не меняет нормативные требования, архитектуру, runtime или лицензию; не занимает слот продуктового плана P/L/V.

## Позиционирование

- Аудитория: CTO, Platform Engineering, AI Engineering, команды с требованиями к работе в собственном контуре.
- Категория: self-hosted AI software engineering platform.
- Отличие: Proof-Driven Delivery — требования, ограниченное исполнение, проверяемые результаты, гейты приёмки.
- Сохранить название EAP и текущий слоган. Расшифровку названия и ребрендинг обсуждать отдельно.
- Экономичность и автономность — проверяемая гипотеза, не доказанное преимущество. Источник состояния: [карта проекта](../openspec/project.md).

## Настройки GitHub About (опубликованы)

Description:

> Self-hosted AI software engineering platform: coordinate coding agents, turn specifications into code, enforce verification gates, and track delivery evidence.

Topics (фактический набор из GitHub API, 20):

```text
agent-orchestration ai-agents ai-coding ai-software-engineering ci-cd code-review code-reviews developer-tools devops devops-tools devsecops kubernetes llm mcp multi-agent openspec platform-engineering rust self-hosted spec-driven-development
```

Homepage: пока сохранить существующую ссылку Docker Hub. Отдельный сайт — последующее решение.

## Порядок работы

| Приоритет | Работа | Состояние / критерий |
| --- | --- | --- |
| P0 | README EN/RU | Влито в main: ясное вступление, схема, пример, текущие возможности, ограничения и лицензия |
| P0 | Доступность демо | Инструкции в main; [порядок проверяемого выпуска](public-demo-release.md). Smoke PASS (run #47145456754); [релиз опубликован](https://github.com/anatse/eap/releases/tag/demo-20261203-54582d4), тег и digest сверены; анонимное скачивание не подтверждено |
| P0 | GitHub About и Topics | Опубликованы владельцем; описание и 20 тегов сверены через GitHub API 2026-12-03 |
| P0 | Docker Hub | Текст в main; публикация в Docker Hub остаётся открытой |
| P1 | Демонстрация процесса | [План и итог испытания](agent-showcase-runbook.md): Gate A accepted; B0.1–B0.4 PASS (поведенческий RED, gate blocked); B0.5 BLOCKED (approval/resume); B1/C NOT RUN; видео нет |
| P1 | Визуальный стиль | Концепт влит в PR #7; [Social Preview 1280×640](images/eap-social-preview.svg) с временным знаком EAP; без переименования. PNG экспортирован и визуально проверен; публикация не подтверждена; загрузить в GitHub Settings → General → Social preview. Не подменять реальные скриншоты макетами |
| P1 | Публичный roadmap и benchmark | Ссылаться на фактические результаты; обновлять только после измерений |
| P1 | Публичный кейс | [EN](cases/evidence-gated-acceptance.md) / [RU](cases/evidence-gated-acceptance.ru.md) — редакционный пакет на ревью |
| P1 | Видеокейс | [Сценарий монтажа](cases/evidence-gated-video.md) и воспроизводимый рендерер подготовлены; MP4 на оригинальных снимках не собран |
| P2 | Публикации | [Черновики, правила площадок и план измерения](cases/launch-posts.md); внешних публикаций пока нет |

## Сценарий ролика (первый цикл)

Первоначальный многоагентный сценарий остановлен с Engineering NO GO; PR #8 влит как документированный частичный результат (`2faf147`). По итоговому отчёту временные объекты закрыты, доказательства сохранены. Первый публичный материал показывает поведенческий RED и заблокированное слияние, отдельно объясняет ограничение managed continuation. [Сценарий 60-секундного видеокейса](cases/evidence-gated-video.md) использует фактические снимки, не живой повтор. Публикация после редакционного и визуального ревью.

## Проверка и границы

- Сопоставить заявления с принятыми capability и текущим roadmap.
- Проверить относительные ссылки, картинки и согласованность EN/RU.
- Не объявлять демо работоспособным без реального smoke test; не публиковать непроверенный релиз.
- Не менять лицензию, имя репозитория, production-инфраструктуру или стратегию без решения владельца.
