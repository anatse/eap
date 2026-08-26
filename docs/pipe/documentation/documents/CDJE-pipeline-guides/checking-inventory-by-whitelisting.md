# Проверка inventory приложения по белым спискам (списку серверов полигона)

## Описание функциональности

Связана с инструкцией [Использование globalInventory при развертывании](using-the-global-inventory-for-deployment.md)

Данный механизм нужен для проверки соответствия хостов, указанных в
**inventory**-файле в репозитории приложения на среде, и хостами
в **globalInventory**-файле в common репозитории среды.

Данная функциональность работает как при запуске job deploy, так и при запуске
job security.

При выявлении различий job deploy будет прекращен с ошибкой. Это
необходимо для предотвращения развертывания приложений на чужие хосты.

## Ограничения использования

- Механизм проверок работает корректно только тогда, когда группы в
  глобальном inventory не пересекаются по имени с группами по имени в
  локальном inventory. То есть не должно быть такого, что в глобальном
  inventory названия групп начиналось с "nginx", "dmgr", "wmq" и т.д.

- Проверка inventory приложения выполняется только для групп dmgr\*, wmq\*,
  nginx\*. То есть если приложение в своих inventory использует специфические
  имена групп, не попадающие под эти шаблоны — их проверка выполняться
  не будет.

- Проверка inventory приложения выполняется для указанных выше групп всегда (при включенной функциональности), а не только когда запущена механика развертывания, использующая данную группу. То есть если развертывание не было запущено на Nginx, группы "nginx" все равно будут проверены в inventory приложения.

- Проверка выполняется только по имени хоста:

    -   Параметр `ansible_host` в проверке не участвует.

    -   Если хост в глобальном inventory и в inventory приложения называется по-разному — проверка отработает некорректно (например, если в
        глобальном указан хост как tkli-2730, а в локальном как tkli-2730.ca.localhost).

## Инструкция по использованию

### Включение функциональности

Функциональность включается в `environment.json`. Значение параметра `"checkInventoryHosts"` должно быть `"true"`

### Настройка функциональности

1.  Выполните миграцию глобальных параметров (галочка
    `MIGRATION_COMMON_CONF` в job security)

2.  В common репозитории появится файл `ansible/globalInventory`

3.  Необходимо заполнить файл globalInventory по инструкции, описанной
    ниже

Если на полигоне у приложения используется поле `sectorId` в `subsystems.json`, то
для групп с именем приложения необходимо будет дописывать `_sectorId` **в
нижнем регистре.**

## globalInventory инструкция по заполнению

### Описание группы hosts_to_deploy — обязательная группа

* В данную группу необходимо указать ссылки на другие группы данного
  inventory, в которых описаны списки серверов данного полигона.
* Данная группа используется при проверке локальных inventory приложения на
  предмет наличия серверов из групп wmq\* и nginx\* (группы inventory приложения)
  в данной группе (hosts_to_deploy). То есть проверяется, что общие
  ресурсы среды указаны в inventory приложения (nginx, сервера mq очередей) точно
  относятся к данному полигону.
* При запуске job security выполняется проверка, аналогичная описанной
  выше, но не для inventory приложения, а для inventory из common-репозитория
  ansible/UTIL_SECURE

**Пример заполнения группы (поле `<sectorId>` должно присутствовать в случае наличия у приложения поля `sectorId` в subsystems.json)**:

```text
[hosts_to_deploy:children]
...
ufs-standin_<sectorId>  
ufs_audit_<sectorId>  
global_nginx  
global_mq
...
```

* ***В данной группе могут быть только ссылки на другие группы***
  (потому что у групп стоит признак `children`). Если требуется внести
  отдельный сервер в эту группу, то необходимо в этом же файле дополнительно
  сделать группу с названием `\[hosts_to_deploy\]` (без `:children`) и внести
  в нее сервера.

* Если остались сервера, которые относятся к полигону, но
  не подходящие ни к одной группе, допускается дополнительно
  указать их в явном виде, как показано ниже. То есть еще раз описать группу
  hosts_to_deploy, но без `:children`, таким образом будет дважды описана
  группа hosts_to_deploy (один раз с `:children` и ссылками на другие
  группы, второй раз со списком серверов).

**Пример**

```text
[hosts_to_deploy]  
somer-server-without-group-1.ca.localhost  
somer-server-without-group-2.ca.localhost
```

### Группы с WAS серверами приложения полигона

* Группа данного вида (по `fpiName` приложения из subsystem.json) используется
  job deploy при развертывании приложения с таким fpiName
* для этого приложения выполняется проверка, что в ее inventory, в группах
  dmgr\*, nginx_was\* отсутствуют хосты, которых нет в этой группе. То
  есть, таким образом, выполняется проверка, что приложение ставится только на те
  сервера, которые выделены для нее

* формат именования группы [<fpiName_из_subsystems.json><sectorId_из_subsystems.json>], при этом поле `<sectorId>` заполняется только в случае наличия у приложения поля `sectorId` в subsystems.json


**Примеры:**

```text
# Cервера приложения standin  
[ufs-standin_<sectorId>]  
server-1.vm.mos.cloud.localhost 
server-2.vm.mos.cloud.localhost

# Cервера приложения Аудит  
[ufs_audit_<sectorId>]
server-3.vm.mos.cloud.localhost  
server-4.vm.mos.cloud.localhost

[healthcheck_agent_<sectorId>:children]
ufs-standin
ufs_audit
```

### Объединения серверов/групп в другие группы для удобного переиспользования в группах выше

* пример — группа с адресами серверов nginx полигона
* ***нельзя*** называть как в inventory приложения, т.е. нельзя называть начиная
  с текста nginx (см. раздел "ограничения" выше в инструкции)

```text
[global_nginx]
server-5.vm.mos.cloud.localhost  
server-6.vm.mos.cloud.localhost
```

* пример — группа с адресами серверов MQ полигона  
  ***нельзя*** называть как в inventory приложения, т.е. нельзя называть начиная
  с wmq (см. раздел "ограничения" выше в инструкции)
```text
[global_mq]
server-7.vm.mos.cloud.localhost  
server-8.vm.mos.cloud.localhost
```


## Использование функциональности

Если функциональность включена, то при запуске job deploy или job security,
будет осуществляться проверка inventory в репозитории приложения или inventory в
common репозитории ansible/UTIL_SECURE/inventory соответственно.

В случае отсутствия хоста в **globalInventory** job будет прекращен с
ошибкой и в лог-файле отразит все отличающиеся хосты.

## Анализ результатов / диагностика проблем

### Примеры лог-файлов, выводимых job deploy при работе функциональности:

```
**11:58:06** Функциональность проверки хостов в inventory приложения на соответствие
списку хостов стенда - включен  
**11:58:06** Будет выполнена проверка групп dmgr\*:was\*:nginx_was\*:
inventory файлов
\[CI00380023_efs_ukofl_ufs-standin_mmv_b2/conf/inventory/inventory,
CI00380023_efs_ukofl_ufs-standin_mmv_b2/conf/inventory/nginx_upstreams_inventory\]
на соответствие группе **<u>ufs-standin</u>** глобальных inventory
CI00380023_efs_ukofl_common_mmv_b2/ansible/globalInventory  
**11:58:10** \[2019-10-11T08:58:10.732Z\] Проверка групп
dmgr\*:was\*:nginx_was\*: в inventory
\[CI00380023_efs_ukofl_ufs-standin_mmv_b2/conf/inventory/inventory,
CI00380023_efs_ukofl_ufs-standin_mmv_b2/conf/inventory/nginx_upstreams_inventory\]
по глобальному списку серверов полигона
(CI00380023_efs_ukofl_common_mmv_b2/ansible/globalInventory) прошла
успешно  
**11:58:14** \[2019-10-11T08:58:14.207Z\] Проверка групп
dmgr\*:nginx\*:wmq\*: в inventory
\[CI00380023_efs_ukofl_ufs-standin_mmv_b2/conf/inventory/inventory\] по
глобальному списку серверов полигона
(CI00380023_efs_ukofl_common_mmv_b2/ansible/globalInventory) прошла
успешно
```

### В случае неуспешной проверки:

```
**14:13:59** fatal: \[ouiefs-6424.vm.mos.cloud.localhost -\>
localhost\]: FAILED! =\> {"changed": false, "msg": "хост отсутствует в
списке хостов данного полигона"}**14:13:59** fatal:
\[ouiefs-6555.vm.mos.cloud.localhost -\> localhost\]: FAILED! =\>
{"changed": false, "msg": "хост отсутствует в списке хостов данного
полигона"}**14:13:59** fatal: \[ouiefs-6556.vm.mos.cloud.localhost -\>
localhost\]: FAILED! =\> {"changed": false, "msg": "хост отсутствует в
списке хостов данного полигона"}**14:13:59** fatal:
\[ouiefs-6350.vm.mos.cloud.localhost -\> localhost\]: FAILED! =\>
{"changed": false, "msg": "хост отсутствует в списке хостов данного
полигона"}**14:13:59** fatal: \[ouiefs-6986.vm.mos.cloud.localhost -\>
localhost\]: FAILED! =\> {"changed": false, "msg": "хост отсутствует в
списке хостов данного полигона"}**14:13:59** fatal:
\[ouiefs-6987.vm.mos.cloud.localhost -\> localhost\]: FAILED! =\>
{"changed": false, "msg": "хост отсутствует в списке хостов данного
полигона"}**14:13:59** ouiefs-6350.vm.mos.cloud.localhost : ok=0
changed=0 unreachable=0 failed=1 **14:13:59**
ouiefs-6424.vm.mos.cloud.localhost : ok=0 changed=0 unreachable=0
failed=1 **14:13:59** ouiefs-6555.vm.mos.cloud.localhost : ok=0
changed=0 unreachable=0 failed=1 **14:13:59**
ouiefs-6556.vm.mos.cloud.localhost : ok=0 changed=0 unreachable=0
failed=1 **14:13:59** ouiefs-6986.vm.mos.cloud.localhost : ok=0
changed=0 unreachable=0 failed=1 **14:13:59**
ouiefs-6987.vm.mos.cloud.localhost : ok=0 changed=0 unreachable=0
failed=1 **14:13:59** **14:13:59**

**14:13:59** Сборка прервана из-за ошибки:**14:13:59**
host.devops.UFSException: В глобальном inventory полигона
CI00380023_efs_ukofl_common_mmv_b2/ansible/globalInventory отсутствуют
вышеперечисленные серверы в группе ufs-standin. Обратитесь к
администратору стенда/полигона.

**14:13:59**  Сборка прервана из-за ошибки:

**14:13:59**  host.devops.UFSException: В глобальном inventory
полигона CI00380023_efs_ukofl_common_mmv_b2/ansible/globalInventory
отсутствуют вышеперечисленные серверы в группе ufs-standin. Обратитесь к
администратору стенда/полигона.
```
