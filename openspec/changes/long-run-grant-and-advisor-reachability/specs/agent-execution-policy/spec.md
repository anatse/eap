## ADDED Requirements

### Requirement: Grant-токен Run живёт не меньше самого Run
<!-- id: REQ-AEP-010 -->
Платформа MUST выпускать или продлевать grant-токен Agent Run на срок не меньше
профиля `deadline_seconds` плюс запас на терминальный отчёт. Продление MUST
сохранять тот же scope и те же ограничения; оно MUST NOT делать токен бессрочным
и MUST NOT расширять права. До конца дедлайна Run платформа MUST принимать этот
токен для записи events, journal, checkpoint и terminal report. Run, завершившийся
по дедлайну, MUST сохранить возможность записать terminal report; ответ `401
invalid or expired token` на этом пути — дефект.

#### Scenario: Run длиннее часа
- **WHEN** Run работает дольше первоначального срока жизни токена, но не дольше
  своего дедлайна
- **THEN** его events и journal принимаются, gap не появляется
- **AND** terminal report сохраняется, а Run закрывается своей причиной, не 401

#### Scenario: Истёкший токен другого Run
- **WHEN** предъявлен токен с истёкшим сроком или от другого Run
- **THEN** платформа отказывает, как и раньше

#### Scenario: Дедлайн пройден
- **WHEN** Run пересёк дедлайн
- **THEN** terminal report всё равно принимается, а причина завершения — дедлайн,
  не «invalid token»
