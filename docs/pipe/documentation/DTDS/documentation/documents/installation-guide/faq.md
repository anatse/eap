# Часто встречающиеся проблемы и пути их устранения

1. У ТУЗ нет необходимых прав, в логах Jenkins job отображена ошибка:
	```
    Failed to deploy artifacts: Could not transfer artifact <наименование артефакта> from/to cd-creds: Transfer failed for <наименование артефакта> 403 Forbidden
    ```
	> Необходимо проверить права у имеющихся ТУЗ, при их наличии проверить корректность заведения credentials в Jenkins.
2. УЗ заблокирована, в логах Jenkins job отображена ошибка:
	```
    Failed to deploy artifacts: Could not transfer artifact <наименование артефакта> from/to cd-creds: Transfer failed for <наименование артефакта> 401 Unauthorized
    ```
	> Необходимо разблокировать УЗ.
3. Настроены Jenkins job Solution Merger и Solution Unpacker, но в указанных для распаковки репозиториях ничего нет. В логах Jenkins job отображена ошибка:
	```
    Failed to deploy artifacts: Could not transfer artifact <наименование артефакта> in cd-creds
    ```
	> Необходимо проверить наличие прав на запись у УЗ, под которым работают Jenkins job.
