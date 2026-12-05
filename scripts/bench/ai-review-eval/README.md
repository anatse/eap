# AI Review eval

Набор `sets/v1.json` содержит versioned diff-fixtures с ожидаемыми findings. Evaluator сравнивает сохранённые результаты профилей, не вызывает модель и не публикует комментарии.

Подготовьте JSON с одним запуском на каждый fixture для каждого pinned-профиля:

```json
{
  "profiles": [
    {
      "profile": "reviewer-profile-id@3",
      "runs": [
        {
          "case_id": "unchecked-parse-result",
          "outcome": "findings",
          "findings": [
            {"file": "src/config.rs", "category": "correctness", "title": "Parse errors are silently discarded"}
          ],
          "cost_micros": 1200,
          "latency_ms": 850
        }
      ]
    }
  ]
}
```

Запуск: `python3 scripts/bench/ai-review-eval/evaluate.py results.json`. Для неизвестной стоимости передавайте `null`: итоговая стоимость профиля тоже останется `null`. `incomplete`, `unavailable` и отсутствующие fixtures помечают профиль неполным, учитывают пропуски в recall и дают ненулевой exit code. Human-dismiss fingerprints передаются в `human_dismissed_fingerprints` и учитываются как false positives.

Для платформенного этапа создайте reviewer-задачи по каждому fixture и pinned-профилю с тегами `reviewer` и `product-process-profile:<uuid>@<version>`, затем создайте eval-run через MCP `create_ai_review_eval_run`. Reviewer публикует JSON-результат через `publish_ai_review_eval_result`; этот инструмент завершает только eval-задачу и не обращается к MR или Merge Gate. `get_ai_review_eval_run` возвращает сохранённые cases и usage receipts: его ответ можно передать evaluator'у как `results.json`. Затем сохраните отчёт через `finish_ai_review_eval_run`. Поле `cost_micros` останется `null`, если receipts не содержат нормализованной стоимости; исходные receipts сохраняются для аудита.

Данные fixtures синтетические и служат регрессионной проверкой формата/метрик; перенос результатов на реальные MR не предполагается. Платформенные прогоны pinned-профилей поверх этого набора описаны в D9 и выполняются отдельным этапом.
