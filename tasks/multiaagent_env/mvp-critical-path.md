# Критический путь MVP автономной разработки

Нормативный план и критерии приёмки находятся в change
[`mvp-ai-programming-path`](../../openspec/changes/mvp-ai-programming-path/).
Этот файл оставлен как короткий вход из каталога исходных сценариев, чтобы
рядом не жила вторая расходящаяся версия плана.

MVP — полный путь `durable chat/explore → propose → approved specification →
internal agent pool / OpenAI-compatible model → autonomous apply → repository
checks → Dev verify → review/rework → human acceptance → sync/archive`. Форма,
сохраняющая текст в `agent_task`, и Job, который только сообщает `completed`,
являются прототипами отдельных звеньев, но не MVP.

За границей первого результата остаются IFT/НТ, нагрузочные испытания,
multi-region, автоматический merge и несколько реализаций production harness.
Подключение собственных моделей через один OpenAI-compatible transport входит в
MVP и не считается отдельным harness adapter.
