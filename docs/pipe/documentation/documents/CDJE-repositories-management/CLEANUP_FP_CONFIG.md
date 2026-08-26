# Самостоятельная очистка репозиториев

При использовании Deploy job для развертывания и отладки приложений доступен сценарий очистки репозиториев конфигурации — `CLEANUP_FP_CONFIG`.

## Предварительные настройки и запуск сценария очистки

Чтобы выполнить очистку конфигурационных файлов в репозитории приложения необходимо:

1. В **environment.json** в настройки стенда (секция `_default`) добавить в `playbooks_custom` соответствующий сценарий `CLEANUP_FP_CONFIG`:
```json
/* ... */
"CLEANUP_FP_CONFIG": {
"id": "следующий id"
},
/* ... */
```
2. В **environment.json** в настройки среды (секция по названию стенда) добавить паттерны `cleanupPattern` поиска файлов, по которым будет проведена очистка.
Можно задать несколько паттернов через пробел:
```
...
"cleanupPattern": "**/config/parameters/*.conf **/data/**/parameters/*.conf",
...
```
> Паттерн необходимо задавать относительно директории выбранного блока — путь до блока будет автоматически добавлен в начало паттерна.
> В примере ниже, если выбран, например, блок core/b1, полный паттерн будет иметь вид: "core/b1/**/config/parameters/*.conf core/b1/**/data/**/parameters/*.conf".
4. Выполнить реконфигурацию Deploy job (запуск сборки без параметров).
5. Собрать с параметрами -> выбрать сценарий `CLEANUP_FP_CONFIG` из списка и нажать **Собрать**.

## Интерпретация результатов очистки

Если очистка выполнена успешно, останутся только файлы с параметрами по заданным паттернам, в которых перед значением параметра стоит `!`.
Если конфигурационный файл таких параметров не содержал, он будет полностью удален.

В лог-файле выполнения сценария можно увидеть список найденных файлов, например:
```
15:08:53 + sh cleanup.sh 'configFpRepo/CI00380023_efs_ukofl_devops_test_fp_mmv_sandbox/core/b1/**/config/parameters/*.conf configFpRepo/CI00380023_efs_ukofl_devops_test_fp_mmv_sandbox/core/b1/**/data/**/parameters/*.conf'
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/config/parameters/devops_test_fp_2.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/config/parameters/devops_test_fp_2_xs.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/config/parameters/devops_test_fp.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/config/parameters/devops_test_fp_xs.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/config/parameters/mq_fp.devops_test_fp.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/config/parameters/websphere.devops_test_fp_2.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/config/parameters/websphere.devops_test_fp.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/data/sup2/parameters/devops_test_fp_sup_import_parameters.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/data/sup2/parameters/devops_test_fp_sup_import_parameters_global.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/data/sup2/parameters/test_config2.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/data/sup2/parameters/test_config.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/data/sup/parameters/devops_test_fp_sup_import_classifiers.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/data/sup/parameters/devops_test_fp_sup_import_groups.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/data/sup/parameters/devops_test_fp_sup_import_parameters.conf
15:08:53 configFpRepo/CE_SUBDIVISION_ukofl_devops_test_fp_mmv_sandbox/core/b1/conf/data/sup/parameters/devops_test_fp_sup_import_parameters_global.conf
```
Изменения в репозитории можно увидеть в соответствующем коммите.  
Файл не содержал значений с `!` и был удален:  
![](./resources/CLEANUP_FP_CONFIG__img-2.png)  
В файле удалены все параметры, кроме параметров со значениями с `!` в начале:  
![](./resources/CLEANUP_FP_CONFIG__img-3.png)  
