# Операция отката Liquibase 

Для программного компонента Deploy tools (CDJE) реализован механизм отката состояния базы данных при помощи сценария **DB_ROLLBACK**. Данный сценарий предназначен для запуска отката миграций Liquibase.

Предполагается, что откат всегда должен выполняться для конкретной версии компонента на состояние до начала установки этой версии.

Для активации сценария **DB_ROLLBACK** необходимо добавить его в файл **_environment.json_** в блок `playbooks_fpi`:

```json
"playbooks_fpi": {
  /* ... */
  "DB_ROLLBACK": {
    "id": 2
  },
  /* ... */
}
```

После чего необходимо выполнить реконфигурации Jenkins job (выполнить запуск без параметров). В результате – в UI Jenkins появится дополнительная опция выбора (чекбокс) для сценария **DB_ROLLBACK**:

![](resources/liquerollback-3.png) 

Для определения точки отката БД, был расширен механизм обновления БД в программном компоненте **DevOps Tools**. Точка отката фиксируется при помощи тега.

Для выполнения сценария **RollBack**, используется сценарий `liquibase rollback {{ tag }}`

:::{attention}
Для успешного отката состояния базы данных необходимо, чтобы используемые скрипты были адаптированы для механизма `rollback`.  
:::

Сценарии Liquibase поддерживают механизм автоматического отката не для всех `<changeSet>`. Список элементов `<changeSet>`, для которых поддерживается автоматический откат:

![](resources/liquerollback-4.png)

Во всех `<changeSet>`, для которых Liquibase не поддерживает автоматический откат, должен быть реализован элемент `<rollback>`: 

![](resources/liquerollback-5.png)

:::{attention}
Перед процедурой отката выполняется [`dryRun`](../CDJE-deployment/CDJE-deploy-to-k8s/R1.2-DryRun-mode-for-deployment-script.md) скриптов отката и поиск `tag` в таблице **liq_databasechangelog**.
:::

Если тег не найден, будет выведено сообщение: 
![](resources/liquerollback-6.png)

Операция отката будет прервана, если проверки не будут пройдены.

## Меры предосторожности

Механизм блокировки **RollBack** активируется в случае, если были выбраны сценарии **DB_UPDATE** или **DB_INIT**:

![](resources/liquerollback-7.png)

Выполнение Jenkins job будет прервано, и будет выведено сообщение:

![](resources/liquerollback-1.png)

## Дополнительный режим механизма отката Liquibase 

Установка тега для отката на последнее изменение предыдущего развертывания в определенных условиях не применима. 
К примеру, если в скриптах используется атрибут `runAlways`. 
В таких случаях необходимо добавить параметр `liq_rollback_add_raw` в блок `dbscripts` в distrib.yaml:

```yaml
dbscripts:
  - file: "package/db/any_liq_changeset.zip"
    no_db_suffix: "true"
    url: "jdbc:postgresql://{{ DB_POSTGRE_HOST }}:{{ DB_POSTGRE_PORT }}/{{ DB_POSTGRE_NAME }}"
    schema: "ext"
    liq_rollback_add_raw: true
    username: "{{ DB_POSTGRE_ADMIN }}"
    password: "{{ DB_POSTGRE_PASS }}"
    definitions:
      - schema_name=ext
```

Данный режим инициирует добавление пустой записи в таблице `liq_databasechangelog` и устанавливает тег на нее. 
При таком подходе удается решить проблему смещения тега в таблице `liq_databasechangelog` при повторном выполнении 
с `changeset` и атрибутом `runAlways`.
