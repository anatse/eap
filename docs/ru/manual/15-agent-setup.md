# Настройка агентов и моделей: практическое руководство

Эта глава для администратора организации, который впервые подключает модель
и хочет запустить на репозитории управляемого worker'а. Здесь есть маршрут
по интерфейсу, конкретные примеры значений, проверка результата и отдельная
инструкция для внешних MCP-клиентов. Подробное описание REST-полей и
эксплуатационных переменных остаётся в [главе 13](13-devops-and-deployment.md),
а назначение MCP-инструментов — в [главе 11](11-mcp-and-agents.md).

> **Снимки интерфейса.** Изображения ниже сняты с текущего React UI. Каталог
> на снимках заполнен синтетическими демонстрационными данными; адреса,
> организации, модели и секреты не относятся к действующей установке.
> Подписи кнопок приведены по англоязычному интерфейсу. Перед работой
> проверьте, что адреса endpoint и названия моделей соответствуют вашей сети.

## Сначала выберите вид агента

| Цель | Что настраивать | Где управляется модель |
|---|---|---|
| Контроллер создаёт Kubernetes Job для задачи репозитория | Provider → Deployment → Runtime и доступность профиля (Assignment) | Каталог моделей организации; Job обращается к API модели напрямую |
| Разработчик работает локально в Claude Code или Codex | MCP endpoint и отдельный ограниченный PAT | В настройках внешнего клиента, не в каталоге Deployment |
| Пользователь хочет ChatGPT как защищённый MCP-клиент | Сейчас сквозной вход по OAuth платформой не поддержан | См. [ограничение ChatGPT](#подключение-chatgpt) |

**Provider** — адрес сервиса модели и учётные данные. **Deployment** —
модель, формат API и настройки передаваемых ей подсказок/tools. **Runtime**
сопоставляет Deployment и worker profile с ролью выполнения. **Assignment**
разрешает профилю работать в выбранной области. PAT, модельный API key и ключ
worker — три разных секрета; не копируйте их друг в друга.

## Требования до начала

1. Войдите в платформу и откройте нужную организацию под пользователем с
   ролью **Admin**. Страница каталога: `/orgs/<org-id>/models` (через
   организационную навигацию — **Models and providers**).
2. Выберите endpoint, доступный **из Kubernetes Pod worker'а**, а не только
   из браузера или с ноутбука. Для внутренней Ollama это обычно DNS Service,
   например `http://ollama.platform-dev.svc.cluster.local:11434/v1`.
3. Убедитесь, что worker image, service account, сетевые политики и секреты
   уже установлены оператором кластера. Каталог описывает конфигурацию
   запуска, но не загружает worker image и не разворачивает саму модель.
4. Подготовьте точное имя модели/API deployment и отдельный API key, если
   модель его требует. Не вставляйте ключ в поле URL, заметки или примеры
   задачи.

Открыв каталог, вы увидите Provider, Deployment, Skill sets, Runtimes,
Availability и список Worker profiles. Экран аудируется; сохранение Provider,
Deployment или Runtime выпускает следующую версию конфигурации.

![Страница каталога моделей организации](images/agent-catalog-overview.jpg)

*Рисунок 1. Каталог организации с примерами Provider, Deployment, Skill set,
Runtime, Assignment и read-only профилем.*

## Маршрут A: внутренняя Ollama для managed worker

### 1. Добавьте Provider

В блоке **Providers** нажмите **Add**. Заполните:

| Поле в форме | Пример | Пояснение |
|---|---|---|
| Identifier | `ollama-local` | Стабильный slug, строчные латинские буквы/цифры/дефисы; далее на него ссылается Deployment |
| Name | `Ollama (internal)` | Читаемая подпись |
| Base URL | `http://ollama.platform-dev.svc.cluster.local:11434/v1` | Kubernetes DNS и OpenAI-compatible API path; проверьте Service/namespace у оператора |
| API key / secret | ключ Ollama, если включена авторизация | Введите в секретное поле; после сохранения ключ нельзя прочитать обратно |

![Форма создания Provider](images/agent-provider-form.jpg)

*Рисунок 2. Форма Provider. Пример внутреннего endpoint; значения на снимке
демонстрационные.*

Нажмите **Save**. Проверьте, что строка `ollama-local` появилась в каталоге
и URL не помечен как `external`. Если Ollama доступна без ключа, используйте
только если это соответствует политике вашего кластера; не подставляйте
фиктивный ключ, ожидая, что он будет проигнорирован.

### 2. Создайте Deployment и проверьте вызов модели

В **Model deployments** нажмите **Add**. Пример для Ollama, собранной с
поддержкой соответствующего JSON tool-call формата:

| Поле | Пример |
|---|---|
| Identifier | `qwen-coder` |
| Provider | `ollama-local` |
| Model ID | `qwen2.5-coder:7b-instruct` |
| Compatibility profile | `ollama-json-content-v1` |
| Capabilities | `tool_calling`, `streaming`, если они реально поддержаны endpoint |
| Max concurrency | `1` для начала |
| Skills | `json-call`, небольшой бюджет, например 4000 символов |

Оставьте новый Deployment выключенным, сохраните его и нажмите **Verify**.
Проверка должна подтвердить фактический вызов, включая используемый формат
инструментов; одного успешного HTTP ответа от `/v1/models` недостаточно.
Если Verify не прошёл, сверяйте URL и модельный тег, сетевой доступ из Pod,
ключ и формат tool calls. Не включайте запись для рабочих задач, пока вызов
не проверен или оператор сознательно не зафиксировал принятие риска.

![Форма создания Deployment](images/agent-deployment-form.jpg)

*Рисунок 3. Форма Deployment с моделью, протоколом, возможностями и
настройками model skills.*

Для облачного API повторите этот шаг с собственным Provider и точным ID
модели. Пример Provider для OpenAI API:

```text
Identifier: openai-api
Name: OpenAI API
Base URL: https://api.openai.com/v1
API key: <ключ проекта из secret manager>
```

Убедитесь, что отправка кода/контекста внешнему поставщику разрешена вашей
организацией. UI предупреждает о внешнем URL и требует подтверждения. Затем
создайте Deployment с `provider=openai-api`, поддерживаемым моделью ID и
`openai-chat-completions-v1`, выполните **Verify**. Настройка OpenAI API как
поставщика модели внутри Job — не подключение пользовательского ChatGPT.

Для Provider, у которого доступен маршрут `/models`, в форме Deployment
можно нажать **Загрузить модели** и выбрать `Model ID` из полученного списка.
Список запрашивается у Provider при загрузке; это не сохранённый каталог
моделей. Если запрос не удался, UI показывает причину, а `Model ID` можно
ввести вручную. Перед сохранением проверьте, что выбран точный ID, который
принимает endpoint модели; успешная загрузка списка сама по себе не заменяет
**Verify**.

Агенту можно поручить читать каталог, получать свежий список моделей и
создавать/обновлять разрешённые Deployment, Profile, Runtime и связанные
сущности через `list_model_catalog`, `list_provider_models`,
`create_model_catalog_entity`, `update_model_catalog_entity` и
`verify_model_deployment` (подробности — в [разделе 11.3](11-mcp-and-agents.md#каталог-моделей-агентская-поверхность)).
Provider, его секрет, удаление записей и принятие непроверенного риска
остаются действиями человека. Сначала настройте Provider в UI, затем
попросите агента создать выключенный Deployment и выполнить Verify; включение
разрешайте только после зелёной проверки.

Для Claude-модели внутри managed worker укажите OpenAI-compatible gateway,
который проксирует запросы к Anthropic:

```text
Identifier: claude-gateway
Name: Claude через внутренний gateway
Base URL: https://litellm.example.com/v1
API key: <ключ gateway из secret manager>

Deployment identifier: claude-coding
Provider: claude-gateway
Model ID: claude-3-7-sonnet  # точное имя, настроенное на gateway
Compatibility profile: openai-chat-completions-v1
```

Здесь `litellm.example.com` — пример, замените его на ваш adapter и его
фактический model alias. Gateway обязан преобразовывать запросы и tool calls
в поддерживаемый worker'ом формат; сначала выполните **Verify**. Managed
worker сейчас не следует настраивать на прямой Anthropic API.

### 3. Настройте skills для модели

В Deployment выберите один из вариантов:

* **Заметки и список tools прямо в Deployment** — подходят, когда настройки
  специфичны для одной модели. В `Notes` напишите короткую инструкцию без
  секретов, например «Для вопросов о требованиях сначала вызови поиск
  спецификаций». В `Tools` указывайте имена из реестра MCP, по одному на
  строку; пустое поле может означать все доступные этому worker'у tools.
* **Skill set** — общий набор заметок и имён tools, который можно назначить
  нескольким Deployment. В **Skill sets → Add** задайте имя `rust-review`,
  заметки `Для Rust проверь обработку ошибок и границы async`, и проверенные
  имена, например `mcp__get_file_content` и `mcp__get_repo_tree`. Затем
  выберите `rust-review` в Deployment. Набор заменяет собственные notes/tools
  этого Deployment; нельзя смешивать обе формы в одной конфигурации.

Это инструкции и список tools, передаваемые модели, а не самостоятельная
система установки файлов `SKILL.md` и не разрешение обходить ACL. Доступные
инструменты всё равно ограничиваются правами репозитория, grant и policy.
`skill_tags` задачи — метки для harness/controller; они автоматически не
загружают Skill set. Skills Claude Code/Codex настраиваются отдельно внутри
самих клиентов.

### 4. Выберите profile и роль Runtime

Worker profile описывает исполняющую среду: image digest, service account,
CPU/RAM, deadline, capabilities, isolation и лимиты попыток. В текущем UI
список подписан **Worker profiles (read-only)**, но кнопки **Add** и **Edit**
открывают форму изменения каталога. Эта подпись означает, что это записи
профиля worker, а не live-статус Job. Создавать их может Admin организации;
значения инфраструктуры — image, service account, доступность Kata — сначала
сверьте с оператором кластера.

В **Worker profiles → Add** задайте:

| Поле | Пример | Назначение |
|---|---|---|
| Identifier | `coding-worker` | Стабильный slug профиля |
| Name / Purpose | `Coding worker` / `Выполняет задачи разработки` | Отображаемое имя и роль в работе |
| Capabilities | `mvp,managed-agent-execution` | Метки возможностей профиля; должны покрывать задачу |
| Allowed tools | пусто или утверждённый список | Ограничение инструментов на уровне профиля |
| Isolation | `standard` | Используйте `kata`, только если Kata runtime установлен и разрешён |
| Worker image digest | `registry.example/agent-worker@sha256:<digest>` | Зафиксированный образ, доступный кластеру |
| Service account | `managed-agent-worker` | Сервисная identity Pod, подготовленная оператором |
| CPU / Memory | `2` / `8Gi` | Ресурсные лимиты контейнера |
| Deadline | `1800` секунд | Максимальная длительность работы |
| Max attempts / escalation depth / advisor consultations | `3` / `1` / `1` | Пределы повторов и эскалации |
| Ready | включить после проверки | Разрешает подбор профиля контроллером |

Нажмите **Save**; дальнейшие правки создают новую версию. Не включайте `Ready`,
пока образ, service account и isolation не проверены на кластере.

![Форма создания Worker profile](images/agent-profile-form.jpg)

*Рисунок 4. Форма Worker profile с ресурсами, лимитами и readiness.*

В **Runtimes → Add** свяжите выбранные `profile_id` и `profile_version` с
Deployment `qwen-coder`, ролью и ограничениями:

| Поле | Пример |
|---|---|
| Identifier | `coding-qwen` |
| Role | `coding` для изменения кода; `explore` для анализа; `propose` для proposal flow |
| Worker profile / version | согласованный `coding-worker`, версия `1` |
| Deployment | `qwen-coder` |
| Priority | `100` (пример значения для порядка выбора runtime) |
| Max concurrency | `1` |
| Allowed networks | только нужные сети, например `platform-api` и `model-endpoint` |

Сохраните Runtime включённым. Один профиль может иметь отдельные Runtime
записи для разных ролей и моделей; для первого запуска оставьте один
подходящий runtime и небольшую concurrency.

![Форма создания Runtime](images/agent-runtime-form.jpg)

*Рисунок 5. Runtime связывает готовый profile, роль и модель Deployment.*

### 5. Разрешите область через Assignment

В **Availability of worker profiles → Add** выберите профиль, его версию,
область доступа и **Allow**. Для пробного запуска лучше выбрать один
конкретный repository, а не всю организацию. Пример: профиль `coding-worker`
доступен только репозиторию `demo/agent-playground`. Сохраните правило и
убедитесь, что оно включено.

![Форма назначения профиля репозиторию](images/agent-assignment-form.jpg)

*Рисунок 6. Ограниченное разрешение Assignment для одного репозитория.*

Assignment разрешает контроллеру выбирать профиль в этой области; он не
выдаёт пользователю или worker'у права чтения/записи репозитория. Действуют
также ACL, grant и policy. Если в каталоге есть включённые правила доступности,
подбор закрыт по умолчанию вне совпавшего разрешения; внимательно проверяйте
более узкие `deny` правила.

### 6. Запустите тестовую задачу и проверьте результат

Создайте небольшую Agent Task в тестовом репозитории с чётким результатом,
например «Добавь unit test для функции X; не меняй другие файлы». Укажите
требуемые capabilities и, если используете, `skill_tags` как метки задачи.
После отправки:

1. Откройте список задач и убедитесь, что новая задача принята.
2. Откройте связанный **Agent Run**: он должен ссылаться на ожидаемые profile,
   версию, Deployment, роль и repository.
3. Проверьте статус/логи Job в Kubernetes, вывод worker и созданный proposal/MR.
4. Убедитесь, что модель получила только ожидаемые MCP tools и что запуск
   завершился ожидаемым результатом.

Если задача остаётся в очереди или запуск не появляется, проверьте по порядку:
`profile.ready` и capabilities → включённый Runtime нужной роли → Deployment
включён и прошёл Verify → Assignment соответствует repository → worker image
доступен → модельный endpoint достижим из Pod → лимиты concurrency и quota.
Controller logs и причина отсутствия eligible profile обычно точнее, чем
повторное создание той же задачи.

## Маршрут B: внешний клиент Claude Code или Codex

Внешний клиент сам запускает модель. Каталог Provider/Deployment/Profile/
Runtime/Assignment на него не влияет: подключается только MCP endpoint
платформы.

1. Создайте отдельный короткоживущий PAT для пользователя/агента с минимальным
   `repo_ids`, `tool_allowlist` и при необходимости `path_globs`. Не используйте
   PAT controller/worker.
   Сначала можно сверить MCP endpoint и доступные команды на странице
   **Connect MCP**:

   ![Страница подключения MCP-клиента](images/mcp-client-setup.jpg)

   *Рисунок 7. Страница подключения MCP; способ передачи учётных данных
   зависит от выбранного клиента.*

2. Для Claude Code на доверенном HTTPS endpoint добавьте Streamable HTTP MCP:

   ```bash
   export EGP_MCP_PAT='<короткоживущий PAT>'
   claude mcp add --transport http --scope user \
     enterprise-git-platform https://git.example.com/mcp \
     --header "Authorization: Bearer ${EGP_MCP_PAT}"
   claude mcp list
   ```

   Проверьте подключение командой `/mcp` в Claude Code и вызовите безопасный
   инструмент чтения в разрешённом тестовом репозитории. Точный способ
   безопасного хранения заголовка зависит от версии клиента; не коммитьте
   PAT в `CLAUDE.md` или репозиторий.
3. Codex можно подключить через репозиторный `demo/mcp_stdio_bridge.py`:

   ```toml
   # ~/.codex/config.toml
   [mcp_servers.enterprise_git_platform]
   command = "python3"
   args = ["/path/to/EnterpriseGitPlatform/demo/mcp_stdio_bridge.py"]
   env = { EGP_MCP_URL = "https://git.example.com/mcp", EGP_MCP_BEARER_TOKEN = "<PAT>" }
   ```

   Храните конфиг пользователя с правами `0600`, исключите его из Git и
   планируйте ротацию секрета. Для dev TLS на self-signed сертификате изучите
   `EGP_MCP_INSECURE_TLS` в примере [главы 13](13-devops-and-deployment.md);
   не отключайте проверку TLS на рабочем endpoint.
4. Откройте список MCP tools клиента и проверьте, что в нём только ожидаемые
   инструменты. Доступ определяется PAT и ACL; Skillset организации не
   устанавливает клиенту локальные навыки.

Больше вариантов client config и ограничения ChatGPT — в [разделе 13.1.2](13-devops-and-deployment.md#1312-поставщики-модели-профили-агента-runtime-и-skills).

## Подключение ChatGPT

Не путайте модель, вызываемую managed worker'ом, с пользовательским
приложением ChatGPT. OpenAI API Provider позволяет Job'у отправлять запросы к
модели при наличии ключа. Это не авторизует интерфейс ChatGPT в репозитории.

Текущий `/mcp` платформы использует платформенный Bearer PAT; OAuth discovery
и OAuth flow для пользовательской авторизации не реализованы. Поэтому
защищённое подключение платформы как ChatGPT custom MCP app пока не проходит
необходимый OAuth сценарий. Не отключайте авторизацию и не создавайте
анонимный endpoint. Когда OAuth появится, администратор сможет настроить
доступный по HTTPS MCP app в **Settings → Apps → Create** (если это доступно
для workspace). См. актуальные требования в [документации OpenAI по
аутентификации MCP](https://developers.openai.com/plugins/build/auth) и
[подключению custom app](https://developers.openai.com/plugins/deploy/connect-chatgpt).

## Быстрая диагностика

| Симптом | Что проверить |
|---|---|
| Deployment не сохраняется | slug уникален в организации; Provider уже есть; поля соответствуют совместимости |
| Verify не проходит | URL доступен из worker Pod, точный model ID, API key/secret, TLS и tool-call формат |
| Не появляется Runtime | Есть готовый worker profile и хотя бы один Deployment |
| Задача принята, но профиль не выбран | `ready`, capabilities, роль Runtime, enabled Deployment и совпадение Assignment/repository |
| Job не может вызвать модель | DNS/service, network policy/`allowed_networks`, секрет, endpoint из namespace worker'а |
| Claude/Codex видит лишние/недостающие tools | PAT allowlist, repository ACL, client reconnect; каталогный Skillset к внешнему клиенту неприменим |
| Внешний API отклоняет данные | Проверить отметку external, организационную политику и approval до включения |

## Связанные главы

- [ИИ-агенты и MCP: PAT, grants, tools, Agent Run](11-mcp-and-agents.md)
- [DevOps: поля каталога, bootstrap profiles, controller и worker](13-devops-and-deployment.md)
- [AI Programming: пользовательский путь от запроса до proposal](14-ai-programming.md)
