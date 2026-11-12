# Задачи

- [ ] 1.1 Реализовать сквозную проверку build identity backend и Dev verification. Requirement: `REQ-BID-001`. Модель: Luna. Зависимости: нет. Доказательство: focused test сначала краснеет, когда механизм внедрения или сравнения SHA отключён; затем тест проходит на реальном build-info маршруте и Dev verification. Изолированная проверка закрепляет точный commit; Dev evidence содержит requested и observed SHA. Ловушка: Jenkins proof stand с echo не выдавать за реальный deploy; `unknown` не считать успешным совпадением.
