# Первые публикации EAP — тексты для владельца

Статус: черновики. Публиковать только после слияния этого пакета и проверки ссылок. Не создавать искусственную активность, не рассылать одинаковый текст по сообществам. Перед публикацией проверить актуальные правила конкретной площадки. Все ссылки ниже ведут на GitHub; публичные кейсы станут доступны после merge.

## Hacker News — опорные факты для автора (не текст публикации)

[Правила HN](https://news.ycombinator.com/newsguidelines.html) запрещают сгенерированные и отредактированные ИИ посты/комментарии, автоматизацию публикаций и систематическое самопродвижение. Владелец пишет собственный текст; не копировать AI-черновики из других разделов сюда. [Show HN](https://news.ycombinator.com/showhn.html) предназначен для работ, которые читатели могут попробовать; перед таким форматом нужно подтвердить доступность установщика и описать его фактические границы.

Опорные факты, не готовый пост:

- EAP: собственный контур, OpenSpec, scoped agent work, evidence-based acceptance.
- Испытание 3–4 декабря: заведомо неправильный Rust-кандидат; точный SHA; два теста прошли, два не прошли; required check заблокировал merge.
- Managed probe остановился на продолжении после человеческого approval; причина не установлена, успешная автономная доставка не подтверждена.
- Демо на Linux предоставляет отдельные sample repositories и MR; воспроизведение Kubernetes-испытания требует настройки.
- BSL 1.1, source-available, не open source.
- Кейс: https://github.com/anatse/eap/blob/main/docs/cases/evidence-gated-acceptance.md
- Репозиторий: https://github.com/anatse/eap

## Reddit — дискуссия о проверках, не массовый рекламный пост

Title: How do you verify that a coding agent actually satisfies its requirement?

I'm building EAP, a self-hosted engineering platform for spec-driven agent work. In a recent experiment, a deliberately wrong Rust implementation could pass a source-text check but failed an independent behavioral test. The platform blocked the merge on the exact candidate commit.

We also hit a real limitation: a managed agent requested human approval, but continuation after approval did not complete. We documented the failure.

I'm interested in how other teams handle acceptance tests that agents cannot rewrite, commit-specific evidence, and human approvals without creating approval loops.

Technical write-up and code: https://github.com/anatse/eap/blob/main/docs/cases/evidence-gated-acceptance.md

Disclosure: I'm the project owner. EAP is source-available (BSL 1.1).

## LinkedIn — краткий профессиональный анонс

AI-generated code is not an accepted engineering result.

In our first EAP engineering case, a deliberately incorrect Rust candidate compiled successfully. Two of four independent behavioral tests failed. The required check was linked to the exact candidate commit, and the platform blocked the merge.

We are building EAP around Proof-Driven Delivery: scoped agent work, versioned requirements and evidence-based acceptance in your own infrastructure.

The experiment also exposed a managed continuation blocker after human approval. We documented that limitation instead of claiming autonomous delivery.

Read the case and try the evaluation installer: https://github.com/anatse/eap

What evidence would your team require before accepting an AI-generated change?

## Habr — авторский технический материал

Заголовок: Почему отчёт ИИ-агента не является доказательством выполнения требования

Лид: Мы создаём EAP — платформу инженерной разработки с ИИ-агентами в собственном контуре. На небольшом эксперименте с Rust и OpenSpec покажу, почему формальная проверка исходников недостаточна, как независимый тест привязывается к точному SHA и как обязательный check блокирует некорректное изменение. Расскажу и о том, что не получилось: продолжение управляемого агента после решения человека осталось заблокировано.

Основу статьи составляет [русскоязычный инженерный кейс](evidence-gated-acceptance.ru.md). Добавить собственное описание мотивации проекта и реальные снимки после визуальной проверки; не выдавать демонстрационную фикстуру за производственный кейс.

Вопрос читателям: какие доказательства выполнения требования вы готовы принять от ИИ-агента, а какие должны формироваться независимо от него?

## Порядок запуска и измерение интереса

1. Сначала опубликовать кейс в main, обновить GitHub и Docker Hub, проверить возможность загрузки демо.
2. Начать с одной технической площадки; отвечать на вопросы содержательно от лица автора проекта.
3. Следующую публикацию адаптировать к обратной связи, а не копировать автоматически.
4. Зафиксировать baseline GitHub stars/forks, доступные release downloads, Docker pulls, входящие issues и содержательные обсуждения.
5. Через 7 и 30 дней сравнить доступные показатели и качественную обратную связь. Скачивания не равны успешным установкам; не выводить конверсию без данных. Не считать звёзды доказательством востребованности.

Цель первого цикла: получить обратную связь о ценности независимых проверок и удобстве первого запуска. Платную рекламу, массовую рассылку и сбор персональных данных не использовать без отдельного решения владельца.

## Исходные показатели до внешнего запуска

Снимок GitHub API 4 декабря 2026 года после merge #9, до новых внешних публикаций в рамках этой работы: 2 stars, 1 fork; 2 загрузки eap-demo.tar.gz, 1 загрузка файла SHA-256. Это счётчики скачиваний, не число установок и не число уникальных пользователей. Docker pulls и статистика внешних публикаций не проверены. Перед первой публикацией записать свежий baseline.
