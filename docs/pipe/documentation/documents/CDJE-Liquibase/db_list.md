# Использование списка FailOver БД

Пример организации `dbscripts` для поддержки списка FailOver БД.

```yaml
dbscripts:
- file: "package/db/test.zip"
  db_list: "{{ DB_LIST }}"
  schema: "ext"
  definitions:
      - "block_id={{ NODE_PATH }}"
      - "tablespace_seed={{custom_tablespace_seed | default('ts_data')}}"
      - "index_seed={{custom_index_seed | default('ts_idx')}}"
```

Для набора скриптов, определяемого в **distrib.yml**, заменяются параметры `url`, `username`, `passwords` на `db_list`.

Переменная `{{ DB_LIST }}` должна быть объявлена в репозитории **common** в файле **ansible/db_lists.yml**. 

Пример файла **db_lists.yml**: 

```yaml
DB_LIST:
  - url: "{{ POSTGRES_DB_URL }}"
    username: "{{ lookup('vars','db.lq.username') }}"
    password: "{{ lookup('vars','db.lq.password') }}"
    enabled: "true"
```
