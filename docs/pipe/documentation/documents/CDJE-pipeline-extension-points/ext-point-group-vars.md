# 1.4 Использование group_vars и отложенная шаблонизация

При разработке модулей (точек расширения) может потребоваться управление сценариями развертывания или содержимым конфигурационных файлов с учетом принадлежности хостов к определенным группам. Для решения этой задачи предусмотрены два механизма:
- [Отложенная шаблонизация](#141-отложенная-шаблонизация)
- [Переменные `group_vars`](#142-работа-с-переменными-group_vars)

## 1.4.1 Отложенная шаблонизация

Отложенная шаблонизация — это механизм, при котором подстановка значений в шаблон происходит непосредственно на этапе выполнения на хосте. Это позволяет использовать магические переменные ([Magic Variables](https://docs.ansible.com/projects/ansible/latest/reference_appendices/special_variables.html#magic-variables)) Ansible в скриптах модуля.

### Пример

```jinja
enable: true
description: 'Пример Magic Variables Ansible'
extend:
  instead:
    - START_DEPLOY
withJobs:
  - deploy
whenSelected: [ ]
run:
  ansible:
    role: '{{ common_scripts_dir }}/command'
    parameters:
      module_name: 'Пример'
      command_list:
        - set -e
        - echo "Запуск на хост: %{ inventory_hostname }%"
```

Тип плейсхолдера `%{}%` не будет раскрыт на этапе шаблонизации `environment.json`, а обработается непосредственно при выполнении Ansible-роли.

## 1.4.2 Работа с переменными group_vars

### Определение переменных в описании модуля

Для задания пользовательских переменных, вычисляемых индивидуально для каждой группы хостов, в точке расширения предусмотрен параметр `group_vars`:
 
```yaml
group_vars: 
   <имя группы>:
     vars: 
        key : value 
```

Пример:

```jinja
enable: true
description: 'Пример Magic Variables Ansible'
extend:
  instead:
    - START_DEPLOY
withJobs:
  - deploy
group_vars: 
    default: 
      vars: 
        LOG_LEVEL: "ERROR"
    all:
      vars:
        LOG_LEVEL: "DEBUG"
    local:
      vars:
        LOG_LEVEL: "INFO"
whenSelected: [ ]
run:
  ansible:
    role: '{{ common_scripts_dir }}/command'
    parameters:
      module_name: 'Пример'
      command_list:
        - set -e
        - echo "Запуск на хост: %{ LOG_LEVEL }%"
```

Группа `default` является синтетической. Переменные, указанные в ней, применяются ко всем группам, определенным в переменной `group` (по умолчанию — `local`).

### Определение переменных в репозитории приложения (app)

Если количество групп велико или требуется задать большое число параметров, рекомендуется использовать директорию `group_vars` в репозитории приложения.

#### Структура

В репозитории приложения создайте директорию `conf/inventory/group_vars`.  
При использовании блочной структуры: `<имя_блока>/conf/inventory/group_vars`.

Для каждой группы в директории `group_vars` создается отдельная директория, а переменные размещаются в файлах с расширением `.yml`.

Пример: 

```yaml
Репозиторий приложения app
└─b2                   
   └───conf               
        ├───config 
        ├───data
        └───inventory         
            └───group_vars     
                │
                ├───all   
                │   └───all.yml
                │      
                └───CI02877632_CASHM_LAYER   
                    └───main.yml        
```
