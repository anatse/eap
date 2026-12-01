## ADDED Requirements

### Requirement: Управляемое AI-ревью MR по title tag
<!-- id: REQ-CR-014 -->
Источник: message:1, message:6, message:8

Репозиторий MUST иметь одно выключенное по умолчанию правило AI-ревью с case-insensitive title tag `AI Review`. Правило MUST задавать до пяти managed reviewer-агентов с моделью, skills и фокусом, последовательный/параллельный порядок и модель синтезатора. Запуск MUST быть ограничен десятью минутами и иметь конечный общий token budget, проверяемый до первого model call. При превышении или невозможности подтвердить бюджет запуск MUST завершиться без частичной публикации. Reviewer и synthesizer MUST быть read-only и трактовать diff как недоверенные данные.

Открытый недрафтовый MR MUST ставить ревью в очередь при открытии/reopen с маркером, добавлении маркера к открытому MR или новом head SHA при сохранённом маркере. Удаление маркера, закрытие MR, смена SHA или отмена MUST запрещать публикацию результата старого состояния. Перед публикацией сервер MUST повторно проверить состояние MR, title marker и head SHA.

Система MUST хранить в PostgreSQL generation и состояния для `(repo_id, mr_id)`. Generation MUST увеличиваться только при переходе маркера absent→present. Идентификатор запуска MUST включать repo, MR, head SHA и generation; повторная доставка события или параллельная обработка MUST NOT создавать дубли. Отмена model calls SHOULD выполняться best effort, но publish gate MUST гарантировать отбрасывание устаревшего результата.

#### Scenario: Маркер добавлен
- **WHEN** title открытого недрафтового MR меняется с отсутствующего маркера на `AI Review`
- **THEN** система ставит один durable запуск с новым generation

#### Scenario: Повтор события
- **WHEN** одно событие повторно доставляется или обрабатывается после рестарта
- **THEN** второй запуск для того же repo, MR, SHA и generation не создаётся

#### Scenario: Маркер снят до публикации
- **WHEN** title теряет маркер до публикации
- **THEN** publish gate отбрасывает результат, даже если model call не удалось отменить

#### Scenario: Новый head SHA
- **WHEN** в MR с маркером появляется новый commit
- **THEN** запускается ревью нового SHA, старый результат не публикуется

#### Scenario: Token budget не подтверждён
- **WHEN** оценка превышает общий budget или не может его подтвердить
- **THEN** model calls не запускаются и частичный результат не публикуется

### Requirement: Синтез и публикация findings управляемого AI-ревью
<!-- id: REQ-CR-015 -->
Источник: message:1, message:2, message:8

Finding MUST содержать category, severity, файл, обоснование, anchor и provenance reviewer-агентов. Система MUST проверять, что line anchor принадлежит текущему diff. Замечание об отсутствии теста/проверки MAY использовать file-level anchor; такие findings MUST дедуплицироваться по `(file, category, normalized title)`. Synthesizer SHOULD объединять дубли. Agreement count MAY показываться только как эвристика, confidence MUST быть только телеметрией.

Система SHOULD по умолчанию публиковать один сводный комментарий на MR без inline-комментариев, только с findings major и critical. Сводка MUST содержать обоснование, severity, provenance и ссылку на файл/строку. Follow-up tasks MUST быть выключены по умолчанию и MAY включаться отдельно с отдельным разрешением; если включены, задачи MUST создаваться только для critical findings. Fingerprint `(repo, MR, file, category, normalized title)` MUST исключать SHA/generation, чтобы повторный finding ссылался на прежнюю задачу, а не создавал дубль.

Система MUST durable-хранить связь сводки с MR, SHA и generation. При новом результате старая сводка MUST помечаться устаревшей; система SHOULD разрешать discussion и добавлять reply. Если разрешение недоступно, система MUST добавить идемпотентный reply по старому comment ID и новому generation. Capability на комментарии и создание задач MUST быть раздельной. Автоматические approve и merge MUST NOT выполняться.

#### Scenario: Только major и critical
- **WHEN** синтезатор возвращает critical, major, minor и info findings
- **THEN** default summary содержит только critical/major и не содержит inline-комментариев

#### Scenario: Задачи выключены
- **WHEN** follow-up tasks выключены
- **THEN** findings не создают задачи

#### Scenario: Fingerprint уже существует
- **WHEN** новый SHA повторно находит проблему с тем же fingerprint
- **THEN** задача не дублируется и сводка указывает прежнюю

#### Scenario: Anchor вне diff
- **WHEN** line anchor отсутствует в текущем diff
- **THEN** finding не публикуется как line-level

#### Scenario: Устаревшая сводка
- **WHEN** публикуется результат нового generation
- **THEN** прежняя сводка маркируется устаревшей один раз, включая retry

#### Scenario: Нет автоматического approve/merge
- **WHEN** ревью завершается
- **THEN** система не выставляет approve и не сливает MR