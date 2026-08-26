# Заполнение websphere.<fp_name>.json

**websphere.<fp_name>.json** — это файл инструкций приложения, описывающий дополнительные создаваемые объекты IBM WebSphere.

Пример заполнения websphere.<fp_name>.json:

```json
{
    "@extends":"websphere.common",
    "@conf":[
    "websphere.common",
    "websphere.fp_name"
    ],

    "systemID":"websphere.fp_name" 
}
```

Изменения при подстановке имени приложения (например, <credit_card>):  

```json
{
    "@extends":"websphere.common",
    "@conf":[
        "websphere.common",
        "websphere.credit_card"
    ],
 
    "systemID":"websphere.credit_card" 
}
```

## Развертывание пользовательского JVM HeapSize в разрезе приложения

Если необходимо завести в дистрибутиве своего приложения переменные Java Virtual Machine (JVM) HeapSize и прописать для них ссылки на зафиксированные эталонные значения, без знака `!`:

1. Добавьте объект `heapSize` в свой дистрибутив (в конфигурационный файл **websphere.<fp_name>.json** папки **config/definitions**) c указанием имени приложения (`fp_name`):

```json
   "heapSize":{
      "type":"heapSize",
      "parent":"_master_websphere.master_heapSize",
      "order":22,  // Пример значения
      "item_name": "fp_name",
      "maxHeapSize":"${#{#item_name}.jvm.parameters.maxHeapSize}",
      "initialHeapSize":"${#{#item_name}.jvm.parameters.initialHeapSize}"
}
```

2. Добавьте две новые переменные непосредственно в дистрибутив (в конфигурационный файл **websphere.<fp_name>.conf** папки **config/parameters**):

```properties
   fp_name.jvm.parameters.initialHeapSize=4096  # Пример значения
   fp_name.jvm.parameters.maxHeapSize=4096      # Пример значения
```

3. Проверьте, что параметр `websphere.fp_name.object.heapSize=!on`.

4. Вместе с администратором стенда проверьте, что существующие JVM-аргументы не противоречат новым значениям max/min `heapSize`:

  - `(-Xmns + -Xmos <= initialHeapSize)`;
  - `(-Xmnx + -Xmox <= maxHeapSize)`.

5. При миграции на каждом стенде в репозитории приложения администраторы по запросу смогут выставлять нужные стенд-специфичные значения.
