# Функциональность создания блочных datasources без пересборки дистрибутива

:::{important}
Если при настройке Jenkins job отметить только параметр **MIGRATION_FP_CONF** (миграция конфигураций дистрибутива в репозиторий приложения), то описываемый в данной инструкции шаг будет пропущен. 
:::

Шаблонизация применяется для всех файлов в директории `conf/config/*`, через переменные вида `$$$ value $$$`, которые берутся из файла дистрибутива **common** — **_common.conf.yml_**.

Для того чтобы в репозиторий приложения на среде мигрировались конфигурации с datasources для каждого блока необходимо нужный блок в conf-файле обернуть в следующее выражение:

```
{% for item in hostvars[inventory_hostname] | select('match', '.*([0-9]|[1-9][0-9]|[1-9][0-9][0-9])_name') | map('regex_replace', '_name', '') | list %}

<your_configs_here>

{% endfor %}
```

Например, для такого **datasource**:

```
jdbs.UFS_REQUEST_ARC_b1=${jdbc.UFS_REQUEST_ARC_b1.isReplicator_${isReplicator}.enable_${b1_ds_enabled}|off}
jdbc.UFS_REQUEST_ARC_b1.isReplicator_true.enable_true=on
jdbc.UFS_REQUEST_ARC_b1.url=${jdbc.dbarch_b1.url}
jdbc.UFS_REQUEST_ARC_b1.alias=UFS_REQUEST_ARC_p1
jdbc.UFS_REQUEST_ARC_b1.user=UFS_REQUEST_ARC_p1
jdbc.UFS_REQUEST_ARC_b1.password=<...>
jdbc.UFS_REQUEST_ARC_b1.maxconn=${jdbc.maxconn}
jdbc.UFS_REQUEST_ARC_b1.minconn=${jdbc.minconn}
jdbc.UFS_REQUEST_ARC_b1.newconn=${jdbc.newconn}
jdbc.UFS_REQUEST_ARC_b1.newconnRetryCount=${jdbc.newconnRetryCount}
jdbc.UFS_REQUEST_ARC_b1.newconnRetryInterval=${jdbc.newconnRetryInterval}
jdbc.UFS_REQUEST_ARC_b1.testconn=${jdbc.testconn}
jdbc.UFS_REQUEST_ARC_b1.testconnInterval=${jdbc.testconnInterval}
jdbc.UFS_REQUEST_ARC_b1.loginTimeout=${jdbc.loginTimeout}
jdbc.UFS_REQUEST_ARC_b1.connTimeout=${jdbc.connectionTimeout}
jdbc.UFS_REQUEST_ARC_b1.purgePolicy=${jdbc.purgePolicy}
jdbc.UFS_REQUEST_ARC_b1.surgeThreshold=${jdbc.surgeThreshold}
jdbc.UFS_REQUEST_ARC_b1.surgeCreationInterval=${jdbc.surgeCreationInterval}
```

вместо всех подобных блочных элементов необходимо сделать один, обернутый в цикл представленный выше, в котором, вместо блока (например — **b1**), будет значение переменной в цикле → `$$$item$$$`.

*Переключатели* к **datasources** оборачиваются в цикл:

```
{% for item in hostvars[inventory_hostname] | select('match', '.*([0-9]|[1-9][0-9]|[1-9][0-9][0-9])_name') | map('regex_replace', '_name', '') | list %}

jdbs.UFS_REQUEST_ARC_$$$item$$$=${jdbc.UFS_REQUEST_ARC_$$$item$$$.isReplicator_${isReplicator}.enable_${$$$item$$$_ds_enabled}|off}
jdbc.UFS_REQUEST_ARC_$$$item$$$.isReplicator_true.enable_true=on

{% endfor %}
```

Сами конфигурации также оборачиваются в тот же цикл:

```
{% for item in hostvars[inventory_hostname] | select('match', '.*([0-9]|[1-9][0-9]|[1-9][0-9][0-9])_name') | map('regex_replace', '_name', '') | list %}

jdbc.UFS_REQUEST_ARC_$$$item$$$.url=${jdbc.dbarch_$$$item$$$.url}
jdbc.UFS_REQUEST_ARC_$$$item$$$.alias=UFS_REQUEST_ARC_$$$item$$$
jdbc.UFS_REQUEST_ARC_$$$item$$$.user=
jdbc.UFS_REQUEST_ARC_$$$item$$$.password=
jdbc.UFS_REQUEST_ARC_$$$item$$$.maxconn=${jdbc.maxconn}
jdbc.UFS_REQUEST_ARC_$$$item$$$.minconn=${jdbc.minconn}
jdbc.UFS_REQUEST_ARC_$$$item$$$.newconn=${jdbc.newconn}
jdbc.UFS_REQUEST_ARC_$$$item$$$.newconnRetryCount=${jdbc.newconnRetryCount}
jdbc.UFS_REQUEST_ARC_$$$item$$$.newconnRetryInterval=${jdbc.newconnRetryInterval}
jdbc.UFS_REQUEST_ARC_$$$item$$$.testconn=${jdbc.testconn}
jdbc.UFS_REQUEST_ARC_$$$item$$$.testconnInterval=${jdbc.testconnInterval}
jdbc.UFS_REQUEST_ARC_$$$item$$$.loginTimeout=${jdbc.loginTimeout}
jdbc.UFS_REQUEST_ARC_$$$item$$$.connTimeout=${jdbc.connectionTimeout}
jdbc.UFS_REQUEST_ARC_$$$item$$$.purgePolicy=${jdbc.purgePolicy}
jdbc.UFS_REQUEST_ARC_$$$item$$$.surgeThreshold=${jdbc.surgeThreshold}
jdbc.UFS_REQUEST_ARC_$$$item$$$.surgeCreationInterval=${jdbc.surgeCreationInterval}

{% endfor %}
```

Аналогично необходимо сделать для JSON-конфигурации, например:

```json
"ds_UFS_REQUEST_ARC_b1": {
"type": "dataSource",
"parent": "_master_jdbc.master_datasource",
"order": 6,
"item_name": "UFS_REQUEST_ARC_b1",
"name": "UFS_REQUEST_ARC_b1",
"jndiName": "jdbc/UFS_REQUEST_ARC_${b1_name}",
"jdbc": "jdbcProvider_Oracle"
},
```

При этом также следует удалить блочные секции, записав вместо них:

```jinja
{% for item in hostvars[inventory_hostname] | select('match', '.*([0-9]|[1-9][0-9]|[1-9][0-9][0-9])_name') | map('regex_replace', '_name', '') | list %}
"ds_UFS_REQUEST_ARC_$$$ item $$$": {
"type": "dataSource",
"parent": "_master_jdbc.master_datasource",
"order": $$$ loop.index + 500 $$$, // ⚠️ Важно! – Оrder указывается таким образом, чтобы он был уникальным, добавляя большое число (например 500), чтобы избежать коллизий
"item_name": "UFS_REQUEST_ARC_$$$item$$$",
"name": "UFS_REQUEST_ARC_$$$item$$$",
"jndiName": "jdbc/UFS_REQUEST_ARC_${$$$item$$$_name}",
"jdbc": "jdbcProvider_Oracle"
},
{% endfor %}
```
